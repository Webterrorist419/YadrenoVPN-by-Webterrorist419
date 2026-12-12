use crate::*;
use std::collections::BTreeSet;
use telegram::{btn, home, page, remember, translate};

fn menu(app: &App, label: &str, mut items: Vec<Vec<Value>>, back: &str) -> Value {
    let mut row = vec![home(app)];
    if !back.is_empty() {
        row.insert(0, btn("⬅️", back));
    }
    items.push(row);
    page(label, items)
}
fn line(label: &str, data: &str) -> Vec<Value> {
    vec![btn(label, data)]
}
fn name(row: &Value) -> String {
    row["name"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| format!("#{}", row["id"]))
}
async fn inbounds(app: &App, chat: i64, cmd: &[&str], previous: &Value) -> Result<Value> {
    let id = cmd
        .get(1)
        .and_then(|v| v.parse().ok())
        .ok_or(Fault("invalid_request"))?;
    let srv = panel::server(app, id).await?;
    let endpoint = digest(
        json!([
            srv["host"],
            srv["port"],
            srv["web_base_path"],
            srv["protocol"],
            srv["selected_inbound_ids"],
            srv["inbound_group_id"]
        ])
        .to_string(),
    );
    let panel = panel::Panel::connect(app, srv.clone()).await?;
    let raw = panel.inbounds().await?;
    let available: Vec<_> = raw.iter().filter(|x| panel::regular(x)).collect();
    let mut selected = BTreeSet::<i64>::new();
    if cmd[0] == "admin_inbounds" {
        for x in &available {
            if panel::selected(&srv, x)? {
                selected.insert(n(&x["id"]));
            }
        }
    } else {
        require(
            previous["server"] == id && previous["endpoint"] == endpoint,
            "conflict",
        )?;
        selected = serde_json::from_value(previous["selected"].clone())?;
    }
    let ids: BTreeSet<_> = available.iter().map(|x| n(&x["id"])).collect();
    if cmd[0] == "admin_select" {
        let item = cmd
            .get(2)
            .and_then(|v| v.parse().ok())
            .ok_or(Fault("invalid_request"))?;
        require(ids.contains(&item), "invalid_request")?;
        if !selected.remove(&item) {
            selected.insert(item);
        }
    }
    if cmd[0] == "admin_save" {
        require(selected.is_subset(&ids), "conflict")?;
        let original = srv.clone();
        let data = json!(selected).to_string();
        let keys = db::run(&app.db, move |c| {
            let tx = c.transaction()?;
            require(
                one(&tx, "SELECT * FROM servers WHERE id=?", [id])? == original,
                "conflict",
            )?;
            tx.execute(
                "UPDATE servers SET selected_inbound_ids=?,inbound_group_id=NULL WHERE id=?",
                params![data, id],
            )?;
            let keys = rows(
                &tx,
                "SELECT id,panel_email,sub_id FROM vpn_keys WHERE server_id=?",
                [id],
            )?;
            tx.commit()?;
            Ok(keys)
        })
        .await?;
        let modified = panel::Panel::connect(app, panel::server(app, id).await?).await?;
        let mut applied = 0;
        for key in &keys {
            if modified
                .sync(s(&key["panel_email"]), s(&key["sub_id"]))
                .await
                .is_ok()
            {
                applied += 1;
            }
        }
        let status = if applied == keys.len() {
            "✅"
        } else {
            "⚠️"
        };
        return Ok(menu(
            app,
            &format!(
                "{status} {} · {applied}/{}",
                html(s(&srv["name"])),
                keys.len()
            ),
            vec![],
            &format!("admin_server:{id}"),
        ));
    }
    remember(
        app,
        chat,
        json!({"server":id,"endpoint":endpoint,"selected":selected}),
    )
    .await;
    let mut list = vec![];
    for x in available {
        let item = n(&x["id"]);
        let status = if selected.contains(&item) {
            "☑️"
        } else {
            "⬜"
        };
        list.push(line(
            &format!(
                "{status} #{item} · {} · {} · {}",
                s(&x["remark"]),
                s(&x["protocol"]),
                n(&x["port"])
            ),
            &format!("admin_select:{id}:{item}"),
        ));
    }
    list.push(line(
        &translate(app, "admin_servers.add_server_confirm_kb.1"),
        &format!("admin_save:{id}"),
    ));
    Ok(menu(
        app,
        &format!("{} · Inbound", html(s(&srv["name"]))),
        list,
        &format!("admin_server:{id}"),
    ))
}
async fn support(app: &App, chat: i64, thread: i64, msg: &Value) -> Result<()> {
    let dest=db::run(&app.db,move|c|{
        let v=one(c,"UPDATE support_threads SET assigned_admin_id=?,last_message_at=CURRENT_TIMESTAMP WHERE id=? AND status='open' AND (assigned_admin_id IS NULL OR assigned_admin_id=?) RETURNING user_telegram_id",[chat,thread,chat])?;
        require(!v.is_null(),"access_denied")?;Ok(n(&v["user_telegram_id"]))
    }).await?;
    let sent = telegram::call(
        app,
        "copyMessage",
        json!({"chat_id":dest,"from_chat_id":chat,"message_id":msg["message_id"]}),
    )
    .await?;
    let (text, mid) = (html(s(&msg["text"])), n(&msg["message_id"]));
    db::run(&app.db,move|c|{
        c.execute("INSERT INTO support_messages(thread_id,sender_type,sender_telegram_id,recipient_telegram_id,text_html,source_chat_id,source_message_id,delivered_message_id) VALUES(?,'admin',?,?,?,?,?,?)",params![thread,chat,dest,text,chat,mid,n(&sent["message_id"])])?;Ok(())
    }).await
}
const FLAGS: &[&str] = &[
    "referral_enabled",
    "web_telegram_login_enabled",
    "web_recovery_email_enabled",
    "coupon_auto_enabled",
    "coupon_lapsed_enabled",
    "stars_enabled",
    "cards_enabled",
    "cryptobot_enabled",
    "yookassa_qr_enabled",
    "stripe_enabled",
    "wata_enabled",
    "platega_enabled",
    "cardlink_enabled",
    "paypal_enabled",
    "nowpayments_enabled",
    "paytabs_enabled",
    "myfatoorah_enabled",
    "demo_payment_enabled",
    "expired_key_deletion_notifications_enabled",
];
pub async fn handle(
    app: &App,
    chat: i64,
    command: &str,
    message: &Value,
    previous: Value,
) -> Result<Value> {
    require(app.cfg.admin_ids.contains(&chat), "access_denied")?;
    let args: Vec<_> = command.split(':').collect();
    let action = args[0];
    let arg = args.get(1).copied().unwrap_or("");
    let id = arg.parse::<i64>().unwrap_or_default();
    let text = s(&message["text"]).trim();
    let back = "admin_panel";
    if action == "admin_modules" {
        return module_jobs::dashboard(app, &args).await;
    }
    if action == "admin_cfg" {
        return controls::handle(app, chat, &args, message, &previous).await;
    }
    if action == "admin_k" {
        return admin_keys::handle(app, chat, &args, message, &previous).await;
    }
    if matches!(action, "admin_page" | "admin_pages" | "admin_ed") {
        return editor::handle(app, chat, command, message, &previous).await;
    }
    if matches!(action, "admin_field" | "admin_store") {
        return catalog_admin::edit(app, chat, &args, message, &previous).await;
    }
    if action.starts_with("admin_provider")
        || action.starts_with("admin_refs")
        || matches!(action, "admin_rate_edit" | "admin_rate_save")
    {
        return finance::handle(app, chat, &args, message, &previous).await;
    }
    if matches!(
        action,
        "admin_broadcast" | "admin_audience" | "admin_compose" | "admin_preview" | "admin_send"
    ) {
        return audience::handle(app, chat, &args, message, &previous).await;
    }
    if action == "admin_backup" {
        let message = match backup::send(app, Some(chat)).await {
            Ok(0) => "✅ Резервная копия отправлена.",
            Ok(_) => "⚠️ Резервная копия отправлена. Некоторым панелям не удалось передать базу.",
            Err(_) => {
                "Не удалось создать или отправить архив. Проверьте свободное место, размер файла и связь с Telegram."
            }
        };
        return Ok(menu(app, message, vec![], "admin_bot_settings"));
    }
    if matches!(action, "admin_remove" | "admin_remove_ok") {
        let confirm = if action == "admin_remove_ok" {
            Some(*args.get(2).ok_or(Fault("invalid_request"))?)
        } else {
            None
        };
        return removal::dialog(app, chat, id, confirm, &previous).await;
    }
    if matches!(action, "admin_inbounds" | "admin_select" | "admin_save") {
        return inbounds(app, chat, &args, &previous).await;
    }
    let prompt: Option<(String, String)> = match action {
        "admin_addserver" => Some((
            "admin_newserver".to_string(),
            catalog_admin::ENDPOINT.into(),
        )),
        "admin_addtariff" => Some((
            "admin_newtariff".into(),
            "Название | 30 day | 100.00 | ГБ | IP | ID группы | immediate / first_use".into(),
        )),
        "admin_addgroup" => Some(("admin_newgroup".into(), "📂 Название группы".into())),
        "admin_adduser" => Some(("admin_newuser".into(), "Telegram ID".into())),
        "admin_find" => Some((
            "admin_search".into(),
            "Telegram ID / @username / #ID".into(),
        )),
        "admin_credit" => Some((format!("admin_amount:{id}"), "± 100.00".into())),
        "admin_reply" => Some((
            format!("admin_answer:{id}"),
            s(&app.seed["page.support_reply_start.text"]).into(),
        )),
        "admin_addpromo" => Some((
            format!("admin_newpromo:{arg}"),
            "Код | % | дней | лимит".into(),
        )),
        "admin_editname" => Some((format!("admin_tariffname:{id}"), "✏️ Название".into())),
        "admin_editprice" => Some((format!("admin_tariffprice:{id}"), "💳 100.00".into())),
        _ => None,
    };
    if let Some((next, label)) = prompt {
        remember(app, chat, json!({"next":next})).await;
        return Ok(menu(app, &label, vec![], back));
    }
    if action == "admin_newserver" {
        require(previous["next"] == "admin_newserver", "access_denied")?;
        let srv = catalog_admin::connect(app, chat, message).await?;
        let sid=db::run(&app.db,move|c|{
            let tx=c.transaction()?;
            tx.execute("INSERT INTO servers(name,host,port,protocol,web_base_path,api_token,panel_version,login,password,selected_inbound_ids) VALUES(?,?,?,?,?,?,?,?,?,'[]')",params![s(&srv["name"]),s(&srv["host"]),n(&srv["port"]),s(&srv["protocol"]),s(&srv["web_base_path"]),srv["api_token"].as_str(),s(&srv["panel_version"]),s(&srv["login"]),s(&srv["password"])])?;
            let id=tx.last_insert_rowid();
            tx.execute("INSERT INTO server_groups VALUES(?,1)",[id])?;
            tx.commit()?;Ok(id)
        }).await?;
        return inbounds(
            app,
            chat,
            &["admin_inbounds", &sid.to_string()],
            &Value::Null,
        )
        .await;
    }
    if action == "admin_answer" {
        support(app, chat, id, message).await?;
        return Ok(menu(app, "✅", vec![], back));
    }
    let retry = if action == "admin_ban" {
        let enabled = match args.get(2) {
            Some(&"1") => true,
            Some(&"0") => false,
            _ => bail!(Fault("invalid_request")),
        };
        policy::change_access(app, id, enabled).await?
    } else {
        0
    };
    let owned = app.clone();
    let cmd = command.to_string();
    let value = text.to_string();
    db::run(&app.db,move|c|{
        let app=&owned;
        let tr=|key:&str|translate(app,key);
        let args=cmd.split(':').collect::<Vec<_>>();
        let arg=args.get(1).copied().unwrap_or("");
        let text=value.as_str();
        let mut buttons=vec![];
        let mut title:String;
        let mut parent=back;
        let mut tab=args[0];
        let mut selected=id;
        let tx=c.transaction()?;
        let numeric=|i:usize|args.get(i).and_then(|x|x.parse::<i64>().ok()).unwrap_or_default();
        let fields=text.split('|').map(str::trim).collect::<Vec<_>>();
        let money=|v:&str|->Result<i64>{
            let value=v.replace(',',".").parse::<rust_decimal::Decimal>()?;
            let scaled=value.checked_mul(100.into()).ok_or(Fault("invalid_request"))?;
            require(scaled.fract().is_zero(),"invalid_request")?;
            Ok(i64::try_from(scaled)?)
        };
        match tab{
            "admin_flag"=>{let flag=FLAGS.get(id as usize).ok_or(Fault("invalid_request"))?;let on=setting(&tx,flag)?!="1";if *flag=="coupon_lapsed_enabled"{coupons::toggle(&tx,on)?;}else{set(&tx,flag,if on{"1"}else{"0"})?;}tab="admin_bot_settings";},
            "admin_newgroup"=>{tx.execute("INSERT INTO tariff_groups(name) VALUES(?)",[text])?;tab="admin_groups";},
            "admin_newtariff"=>{
                require(fields.len()==7,"invalid_request")?;
                let (value,unit)=fields[1].split_once(' ').ok_or(Fault("invalid_request"))?;
                let duration=value.parse::<i64>()?;
                let days=match unit{"hour"=>0,"day"=>duration,"month"=>duration.checked_mul(30).context("duration")?,_=>bail!(Fault("invalid_request"))};
                let price=money(fields[2])?;
                let gb=fields[3].parse::<i64>()?;let ips=fields[4].parse::<i64>()?;
                require(!fields[0].is_empty()&&(0..=36500).contains(&duration)&&price>=0&&(0..=10000000).contains(&gb)&&(0..1000).contains(&ips)&&matches!(fields[6],"immediate"|"first_use")&&(duration>0||unit!="hour"&&fields[6]=="immediate"),"invalid_request")?;
                require(!one(&tx,"SELECT id FROM tariff_groups WHERE id=?",[fields[5].parse::<i64>()?])?.is_null(),"not_found")?;
                tx.execute("INSERT INTO tariffs(name,duration_days,duration_value,duration_unit,activation_mode,traffic_limit_gb,max_ips,price_minor,group_id,is_active) VALUES(?,?,?,?,?,?,?,?,?,1)",params![fields[0],days,duration,unit,if unit=="hour"{"first_use"}else{fields[6]},gb,ips,price,fields[5].parse::<i64>()?])?;
                tab="admin_tariffs";
            },
            "admin_settrial"=>{tx.execute("UPDATE trial_offers SET tariff_id=?,is_enabled=1 WHERE is_primary=1",[id])?;tab="admin_trials";},
            "admin_trialoff"=>{tx.execute("UPDATE trial_offers SET is_enabled=0",[])?;tab="admin_trials";},
            "admin_scope"=>{set(&tx,"trial_usage_scope",if setting(&tx,"trial_usage_scope")?=="once_per_user"{"once_per_group"}else{"once_per_user"})?;tab="admin_trials";},
            "admin_toggle_server"=>{tx.execute("UPDATE servers SET is_active=1-is_active WHERE id=?",[id])?;tab="admin_server";},
            "admin_groupserver"=>{
                let g=numeric(2);
                if tx.execute("DELETE FROM server_groups WHERE server_id=? AND group_id=?",[id,g])?==0{tx.execute("INSERT INTO server_groups VALUES(?,?)",[id,g])?;}
                tab="admin_server";
            },
            "admin_toggle_tariff"=>{tx.execute("UPDATE tariffs SET is_visible=1-is_visible WHERE id=? AND system_type IS NULL",[id])?;tab="admin_tariff";},
            "admin_tariffname"=>{tx.execute("UPDATE tariffs SET name=? WHERE id=? AND system_type IS NULL",params![text,id])?;tab="admin_tariff";},
            "admin_tariffprice"=>{let price=money(text)?;require(price>=0,"invalid_request")?;tx.execute("UPDATE tariffs SET price_minor=?,sale_currency=NULL,sale_price_minor=NULL WHERE id=? AND system_type IS NULL",[price,id])?;tab="admin_tariff";},
            "admin_deletetariff"=>{require(one(&tx,"SELECT 1 FROM trial_offers WHERE tariff_id=? LIMIT 1",[id])?.is_null(),"action_unavailable")?;tx.execute("UPDATE tariffs SET is_active=0,is_visible=0,is_deleted=1 WHERE id=? AND system_type IS NULL",[id])?;tab="admin_tariffs";},
            "admin_newuser"=>{let tid=text.parse::<i64>()?;require((1..1i64<<52).contains(&tid),"invalid_request")?;require(one(&tx,"SELECT id FROM users WHERE telegram_id=?",[tid])?.is_null(),"conflict")?;selected=db::user(&tx,&json!({"id":tid}),"")?;tab="admin_user";},
            "admin_search"=>{selected=n(&one(&tx,"SELECT id FROM users WHERE merged_into_user_id IS NULL AND (telegram_id=?1 OR username=?2 COLLATE NOCASE OR '#'||id=?1 OR account_name=?1 COLLATE NOCASE OR EXISTS(SELECT 1 FROM vpn_keys k WHERE k.user_id=users.id AND (k.panel_email=?1 OR k.sub_id=?1 OR k.custom_name=?1 COLLATE NOCASE))) LIMIT 1",[text,text.trim_start_matches('@')])?["id"]);tab="admin_user";},
            "admin_ban"=>{tab="admin_user";},
            "admin_monthly"=>{tx.execute("UPDATE tariff_groups SET monthly_traffic_reset_enabled=? WHERE id=?",params![numeric(2)==1,id])?;tab="admin_groups";},
            "admin_amount"=>{
                let delta=money(text)?;
                let before=n(&one(&tx,"SELECT personal_balance FROM users WHERE id=?",[id])?["personal_balance"]);
                let after=before.checked_add(delta).ok_or(Fault("invalid_request"))?;
                require(after>=0,"balance_insufficient")?;
                tx.execute("UPDATE users SET personal_balance=? WHERE id=?",[after,id])?;
                tx.execute("INSERT INTO balance_operations(user_id,operation_type,delta_cents,delta_minor,currency,balance_before,balance_after,source,performed_by) VALUES(?,?,?,?,?,?,?,'admin',?)",params![id,if delta>=0{"credit"}else{"debit"},delta,delta,setting(&tx,"base_currency")?,before,after,chat])?;
                tab="admin_user";
            },
            "admin_grant"=>{
                let t=one(&tx,"SELECT * FROM tariffs WHERE id=? AND is_deleted=0 AND system_type IS NULL",[numeric(2)])?;
                require(!t.is_null(),"tariff_unavailable")?;
                keys::draft(&tx,id,&t)?;tab="admin_user";
            },
            "admin_newpromo"=>{
                require(fields.len()==4&&matches!(arg,"promo"|"coupon"),"invalid_request")?;
                let days=fields[2].parse::<i64>()?;
                let limit=fields[3].parse::<i64>()?;
                tx.execute("INSERT INTO promo_codes(type,code,discount_percent,expires_at,activation_limit,created_by_admin_id) VALUES(?,?,?,datetime('now','+'||?||' days'),?,?)",params![arg,fields[0],fields[1].parse::<i64>()?,days,limit,chat])?;
                tab="admin_marketing";
            },
            "admin_promo_toggle"=>{tx.execute("UPDATE promo_codes SET is_active=1-is_active WHERE id=?",[id])?;tab="admin_marketing";},
            _=>{}
        }
        match tab{
            "admin_panel"=>{
                parent="";
                let stats=one(&tx,"SELECT (SELECT count(*) FROM users WHERE merged_into_user_id IS NULL) AS users,(SELECT count(*) FROM vpn_keys) AS keys,(SELECT count(*) FROM payments WHERE status='paid') AS payments,(SELECT count(*) FROM servers WHERE is_active=1) AS servers",[])?;
                title=format!("<b>WTPN</b>\n👥 {} · 🔑 {} · 💳 {} · 🖥 {}",stats["users"],stats["keys"],stats["payments"],stats["servers"]);
                let mut main=vec![];
                for (idx,cmd) in [(1,"admin_servers"),(2,"admin_payments"),(3,"admin_users"),(4,"admin_marketing"),(5,"admin_bot_settings")]{main.push(btn(&tr(&format!("admin_misc.admin_main_menu_kb.{idx}")),cmd));}
                buttons.extend(main.chunks(2).map(|row|row.to_vec()));
            },
            "admin_servers"=>{
                title=tr("admin_misc.admin_main_menu_kb.1");
                for row in rows(&tx,"SELECT id,name,is_active FROM servers ORDER BY id",[])?{buttons.push(line(&format!("{} {}",if row["is_active"]==1{"🟢"}else{"⚪"},name(&row)),&format!("admin_server:{}",row["id"])));}
                buttons.push(line(&tr("admin_servers.servers_list_kb.2"),"admin_addserver"));
            },
            "admin_server"=>{
                parent="admin_servers";
                let r=one(&tx,"SELECT name,host,port,panel_version,selected_inbound_ids,is_active,max_users FROM servers WHERE id=?",[id])?;
                title=format!("<b>{}</b> · {}:{}\n3x-ui {} · {}",html(&name(&r)),html(s(&r["host"])),r["port"],html(s(&r["panel_version"])),html(s(&r["selected_inbound_ids"])));
                title.push_str(&format!("\nЛимит пользователей — {}",r["max_users"]));
                buttons.push(line("Проверить подключение и версию",&format!("admin_cfg:check:{id}")));
                buttons.push(vec![btn("Название",&format!("admin_field:srvname:{id}")),btn("Лимит",&format!("admin_field:capacity:{id}"))]);
                buttons.push(line("⚙️ Подключение к панели",&format!("admin_field:connection:{id}")));
                buttons.push(line("☑️ Inbound",&format!("admin_inbounds:{id}")));
                buttons.push(line(&tr(if r["is_active"]==1{"admin_servers.server_view_kb.2"}else{"admin_servers.server_view_kb.3"}),&format!("admin_toggle_server:{id}")));
                for group in rows(&tx,"SELECT id,name,EXISTS(SELECT 1 FROM server_groups WHERE server_id=? AND group_id=tariff_groups.id) AS active FROM tariff_groups",[id])?{
                    buttons.push(line(&format!("{} 📂 {}",if group["active"]==1{"☑️"}else{"⬜"},name(&group)),&format!("admin_groupserver:{id}:{}",group["id"])));
                }
            },
            "admin_payments"=>{
                title=tr("admin_misc.admin_main_menu_kb.2");
                buttons.push(line("💳 Платёжные системы","admin_providers"));
                for (idx,item) in [(4,"admin_groups"),(5,"admin_tariffs"),(6,"admin_rates"),(7,"admin_trials")]{buttons.push(line(&tr(&format!("admin_payments.payments_menu_kb.{idx}")),item));}
                buttons.push(line("⚙️","admin_bot_settings"));
            },
            "admin_rates"=>{
                parent="admin_payments";
                title=setting(&tx,"base_currency")?;
                buttons.push(line("✏️ Изменить курс","admin_rate_edit"));
                for r in rows(&tx,"SELECT * FROM currency_rates",[])?{title.push_str(&format!("\n{} → {} · {}",s(&r["base_currency"]),s(&r["target_currency"]),s(&r["units_per_base"])));}
            },
            "admin_groups"=>{
                parent="admin_payments";
                title=tr("admin_payments.payments_menu_kb.4");
                title.push_str("\nСбрасывать трафик 1-го числа для выбранных групп");
                for r in rows(&tx,"SELECT id,name,monthly_traffic_reset_enabled,subscription_parent_group_id FROM tariff_groups ORDER BY sort_order",[])?{
                    let active=r["monthly_traffic_reset_enabled"]==1;
                    let gid=n(&r["id"]);
                    if let Some(parent)=r["subscription_parent_group_id"].as_i64(){title.push_str(&format!("\n#{gid} → #{parent}"));}
                    buttons.push(line(&format!("{} #{} · {}",if active{"✅"}else{"⬜"},r["id"],name(&r)),&format!("admin_monthly:{}:{}",r["id"],if active{0}else{1})));
                    buttons.push(vec![btn("Название",&format!("admin_field:groupname:{gid}")),btn("Связать",&format!("admin_field:parent:{gid}")),btn("Порядок",&format!("admin_field:groupsort:{gid}"))]);
                }
                buttons.push(line("➕ 📂","admin_addgroup"));
            },
            "admin_tariffs"|"admin_trials"|"admin_pick"=>{
                parent="admin_payments";
                title=tr(if tab=="admin_trials"{"admin_payments.payments_menu_kb.7"}else{"admin_payments.payments_menu_kb.5"});
                for r in rows(&tx,"SELECT id,name,price_minor FROM tariffs WHERE is_deleted=0 AND system_type IS NULL ORDER BY display_order,id",[])?{
                    let data=match tab{"admin_trials"=>format!("admin_settrial:{}",r["id"]),"admin_pick"=>format!("admin_grant:{id}:{}",r["id"]),_=>format!("admin_tariff:{}",r["id"])};
                    buttons.push(line(&format!("{} · {}",name(&r),payment::amount(n(&r["price_minor"]),"RUB")),&data));
                }
                if tab=="admin_trials"{buttons.push(vec![btn("⏸","admin_trialoff"),btn(&setting(&tx,"trial_usage_scope")?,"admin_scope")]);}
                if tab=="admin_tariffs"{buttons.push(line(&tr("admin_tariffs.tariffs_list_kb.1"),"admin_addtariff"));}
            },
            "admin_tariff"=>{
                parent="admin_tariffs";
                let t=one(&tx,"SELECT * FROM tariffs WHERE id=?",[id])?;
                title=format!("{} · {} {}\n{} {} · {} GB · {} IP",html(&name(&t)),payment::amount(n(&t["price_minor"]),"RUB"),setting(&tx,"base_currency")?,t["duration_value"].as_i64().unwrap_or(n(&t["duration_days"])),s(&t["duration_unit"]),t["traffic_limit_gb"],t["max_ips"]);
                title.push_str(&format!("\nГруппа #{} · {}\n{}",t["group_id"],if t["activation_mode"]=="first_use"{"С первого подключения"}else{"С момента покупки"},html(s(&t["description"]))));
                for group in [[("Срок","term"),("Трафик","quota"),("Устройства","devices")],[("Описание","desc"),("Группа","groupid"),("Порядок","position")]]{
                    buttons.push(group.into_iter().map(|(label,key)|btn(label,&format!("admin_field:{key}:{id}"))).collect());
                }
                buttons.push(vec![btn("✏️",&format!("admin_editname:{id}")),btn("💳",&format!("admin_editprice:{id}"))]);
                buttons.push(line(&tr(if t["is_visible"]==1{"admin_tariffs.tariff_view_kb.2"}else{"admin_tariffs.tariff_view_kb.3"}),&format!("admin_toggle_tariff:{id}")));
                buttons.push(line("🗑",&format!("admin_confirmdel:{id}")));
            },
            "admin_confirmdel"=>{title="🗑️ ?".into();buttons.push(line("✅",&format!("admin_deletetariff:{id}")));},
            "admin_users"|"admin_filters"=>{
                let filters=tab=="admin_filters";
                let mask=u16::try_from(if filters{id}else{numeric(2)})?;
                (title,buttons)=audience::directory(app,&tx,filters,mask,id)?;
                if filters {parent="admin_users";}
            },
            "admin_user"=>{
                parent="admin_users";
                let u=one(&tx,"SELECT id,username,telegram_id,personal_balance,is_banned,is_bot_blocked,referral_coefficient FROM users WHERE id=? AND merged_into_user_id IS NULL",[selected])?;
                require(!u.is_null(),"not_found")?;
                title=format!("#{} · {} @{}\n💳 {} {}",u["id"],u["telegram_id"],html(s(&u["username"])),payment::amount(n(&u["personal_balance"]),"RUB"),setting(&tx,"base_currency")?);
                if retry>0{title.push_str(&format!("\n⚠️ Ожидают синхронизации с 3x-ui — {retry}. Бот повторит запрос."));}
                if u["is_bot_blocked"]==1{title.push_str("\n⛔ Пользователь заблокировал бота");}
                for k in rows(&tx,"SELECT id,custom_name,expires_at FROM vpn_keys WHERE user_id=? ORDER BY id DESC",[selected])?{
                    buttons.push(line(&format!("🔑 #{} · {} · {}",k["id"],s(&k["custom_name"]),k["expires_at"].as_str().unwrap_or("∞")),&format!("admin_k:card:{selected}:{}",k["id"])));
                }
                buttons.push(line("➕ Выдать индивидуальную подписку",&format!("admin_k:issue:{selected}:0")));
                buttons.push(line(&format!("Реферальный коэффициент ×{}",u["referral_coefficient"]),&format!("admin_k:coefficient:{selected}:0")));
                buttons.push(line(&tr("admin_users.user_view_kb.1"),&format!("admin_pick:{selected}")));
                buttons.push(line("💰 ±",&format!("admin_credit:{selected}")));
                if !app.cfg.admin_ids.contains(&n(&u["telegram_id"])) {
                    buttons.push(line("🗑 Удалить аккаунт",&format!("admin_remove:{selected}")));
                }
                buttons.push(line(&tr(if u["is_banned"]==1{"admin_users.user_view_kb.7"}else{"admin_users.user_view_kb.8"}),&format!("admin_ban:{selected}:{}",if u["is_banned"]==1{0}else{1})));
            },
            "admin_marketing"=>{
                title=tr("admin_misc.admin_main_menu_kb.4");
                buttons.push(line("👥 Реферальная программа","admin_refs"));
                for (index,cmd) in [(1,"admin_broadcast"),(2,"admin_bot_settings"),(3,"admin_codes:promo"),(4,"admin_codes:coupon")]{buttons.push(line(&tr(&format!("admin_misc.marketing_menu_kb.{index}")),cmd));}
            },
            "admin_codes"=>{
                parent="admin_marketing";title=arg.into();
                buttons.push(line("➕",&format!("admin_addpromo:{arg}")));
                for p in rows(&tx,"SELECT id,code,discount_percent,is_active FROM promo_codes WHERE type=? ORDER BY id DESC LIMIT 80",[arg])?{
                    buttons.push(line(&format!("{} {} · {}%",if p["is_active"]==1{"✅"}else{"⬜"},s(&p["code"]),p["discount_percent"]),&format!("admin_promo_toggle:{}",p["id"])));
                }
            },
            "admin_bot_settings"=>{
                title=tr("admin_misc.admin_main_menu_kb.5");
                buttons.push(line("📝 Страницы","admin_pages"));
                buttons.push(line("🧩 Расширения","admin_modules"));
                buttons.push(line("⚙️ Устройства, сроки, уведомления и оформление","admin_cfg:list"));
                buttons.push(line("📦 Создать резервную копию","admin_backup"));
                for (i,key) in FLAGS.iter().enumerate(){if (5..=17).contains(&i){continue} buttons.push(line(&format!("{} {key}",if setting(&tx,key)?=="1"{"✅"}else{"⬜"}),&format!("admin_flag:{i}")));}
            },
            _=>bail!(Fault("action_unavailable"))
        }
        tx.commit()?;Ok(menu(app,&title,buttons,parent))
    }).await
}
