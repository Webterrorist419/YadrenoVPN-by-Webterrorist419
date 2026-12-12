//! Edit individual Telegram page fields, preserving unrelated overrides by button ID.
use crate::*;
use telegram::{btn, page, remember};

pub fn buttons(row: &Value) -> Vec<Value> {
    let mut layout =
        serde_json::from_str::<Vec<Value>>(s(&row["buttons_default"])).unwrap_or_default();
    let edits = serde_json::from_str::<Vec<Value>>(s(&row["buttons_custom"])).unwrap_or_default();
    for item in edits {
        if s(&item["id"]).is_empty() {
            continue;
        }
        if let Some(default) = layout.iter_mut().find(|d| d["id"] == item["id"]) {
            *default = item
        } else {
            layout.push(item)
        }
    }
    layout.sort_by_key(|v| (n(&v["row"]), n(&v["col"])));
    layout
}
fn valid_target(c: &Connection, kind: &str, url: &str) -> Result<()> {
    let ok=match kind{
        "web_app" if url=="%web_app_url%"=>true,
        "url"|"web_app"=>url::Url::parse(url).is_ok_and(|u|u.username().is_empty()&&u.password().is_none()&&u.host_str().is_some()&&
            (u.scheme()=="https" || kind=="url"&&matches!(u.scheme(),"http"|"tg"))),
        "page"=>url.len()<=59&&!one(c,"SELECT 1 FROM pages WHERE page_key=? AND page_kind IN ('core','custom','legacy_custom')",[url])?.is_null(),
        "internal"=>matches!(url,"cmd_my_keys"|"cmd_back_main"|"cmd_trial"|"cmd_buy"|"cmd_profile"|"cmd_help"|"cmd_support"|"cmd_show_id"|"cmd_referral"),
        _=>false
    };
    require(ok, "invalid_request")
}
fn label(v: &str) -> Result<()> {
    require(
        (1..=64).contains(&v.chars().count())
            && !v.contains(['<', '>'])
            && !v.chars().any(char::is_control),
        "invalid_request",
    )
}
fn media(msg: &Value) -> Result<(&str, &str)> {
    for key in ["photo", "video", "animation", "document"] {
        let item = if key == "photo" {
            msg[key]
                .as_array()
                .and_then(|v| v.last())
                .unwrap_or(&Value::Null)
        } else {
            &msg[key]
        };
        if let Some(file) = item["file_id"].as_str() {
            return Ok((key, file));
        }
    }
    bail!(Fault("invalid_request"))
}
fn save(c: &Connection, row: &Value, op: &str, index: usize, msg: &Value) -> Result<()> {
    let id = n(&row["id"]);
    let text = s(&msg["text"]).trim();
    match op {
        "reset" => {
            c.execute("UPDATE pages SET text_custom=NULL,buttons_custom=NULL,image_custom=NULL,media_type_custom=NULL,updated_at=CURRENT_TIMESTAMP WHERE rowid=?",[id])?;
        }
        "text" => {
            let max = if s(&row["media"]).is_empty() {
                4096
            } else {
                1024
            };
            require(
                !text.is_empty() && text.chars().count() <= max,
                "invalid_request",
            )?;
            c.execute(
                "UPDATE pages SET text_custom=?,updated_at=CURRENT_TIMESTAMP WHERE rowid=?",
                params![text, id],
            )?;
        }
        "media" | "clear" => {
            let (kind, file) = if op == "media" {
                require(s(&row["text"]).chars().count() <= 1024, "invalid_request")?;
                media(msg)?
            } else {
                ("", "")
            };
            c.execute("UPDATE pages SET image_custom=?,media_type_custom=?,updated_at=CURRENT_TIMESTAMP WHERE rowid=?",params![file,kind,id])?;
        }
        _ => {
            let layout = buttons(row);
            let mut edits = if row["buttons_custom"].is_null() {
                vec![]
            } else {
                serde_json::from_str::<Vec<Value>>(s(&row["buttons_custom"]))?
            };
            let mut b = if op == "add" {
                require(layout.len() < 100, "invalid_request")?;
                let fields = text.splitn(3, '|').map(str::trim).collect::<Vec<_>>();
                require(fields.len() == 3, "invalid_request")?;
                label(fields[0])?;
                valid_target(c, fields[1], fields[2])?;
                let next = layout
                    .iter()
                    .map(|v| n(&v["row"]))
                    .max()
                    .unwrap_or(-1)
                    .saturating_add(1);
                json!({"id":format!("custom_{}",&uuid::Uuid::new_v4().simple().to_string()[..12]),"row":next,"col":0,"label":fields[0],"color":"secondary","is_hidden":false,"action_type":fields[1],"action_value":fields[2]})
            } else {
                layout.get(index).ok_or(Fault("invalid_request"))?.clone()
            };
            edits.retain(|v| v["id"] != b["id"]);
            let defaults: Vec<Value> = serde_json::from_str(s(&row["buttons_default"]))?;
            let default = defaults.iter().find(|d| d["id"] == b["id"]);
            match op {
                "add" => {}
                "visibility" => b["is_hidden"] = json!(b["is_hidden"] != true),
                "name" => {
                    label(text)?;
                    b["label"] = json!(text);
                }
                "target" => {
                    let kind = s(&b["action_type"]);
                    valid_target(c, kind, text)?;
                    b["action_value"] = json!(text);
                }
                "position" => {
                    let fields = text
                        .split_whitespace()
                        .map(str::parse::<u16>)
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                    require(
                        fields.len() == 2
                            && fields[0] > 0
                            && fields[0] <= 100
                            && fields[1] > 0
                            && fields[1] <= 8,
                        "invalid_request",
                    )?;
                    require(
                        !layout.iter().any(|other| {
                            other["id"] != b["id"]
                                && other["row"] == fields[0] - 1
                                && other["col"] == fields[1] - 1
                        }),
                        "invalid_request",
                    )?;
                    b["row"] = json!(fields[0] - 1);
                    b["col"] = json!(fields[1] - 1);
                }
                "primary" | "secondary" | "danger" | "success" => b["color"] = json!(op),
                "remove" => {
                    if default.is_some() {
                        b["is_hidden"] = json!(true)
                    } else {
                        b = Value::Null
                    }
                }
                "restore" => {
                    require(default.is_some(), "invalid_request")?;
                    b = Value::Null;
                }
                _ => bail!(Fault("invalid_request")),
            }
            if !b.is_null() && default != Some(&b) {
                edits.push(b);
            }
            let raw = if edits.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&edits)?)
            };
            c.execute(
                "UPDATE pages SET buttons_custom=?,updated_at=CURRENT_TIMESTAMP WHERE rowid=?",
                params![raw, id],
            )?;
        }
    }
    Ok(())
}
fn load(c: &Connection, key: &str) -> Result<Value> {
    let row=one(c,"SELECT rowid AS id,*,coalesce(text_custom,text_default) AS text,coalesce(image_custom,image_default) AS media
        FROM pages WHERE (page_key=?1 OR cast(rowid AS TEXT)=?1) AND page_kind IN ('core','custom','legacy_custom') ORDER BY page_key=?1 DESC LIMIT 1",[key])?;
    require(!row.is_null(), "invalid_request")?;
    Ok(row)
}
fn fingerprint(row: &Value) -> String {
    digest(row.to_string())[..12].to_owned()
}
fn dialog(c: &mut Connection, cmd: &str, msg: &Value, previous: &Value) -> Result<(Value, Value)> {
    let a = cmd.split(':').collect::<Vec<_>>();
    let arg = |i: usize| a.get(i).copied().unwrap_or_default();
    let mut kb = vec![];
    if arg(0) == "admin_pages" {
        let start = arg(1).parse::<u32>().unwrap_or(0);
        let pages = rows(
            c,
            "SELECT page_key,rowid AS id FROM pages WHERE page_kind IN ('core','custom','legacy_custom') ORDER BY page_key LIMIT 31 OFFSET ?",
            [start],
        )?;
        for p in pages.iter().take(30) {
            kb.push(vec![btn(
                s(&p["page_key"]),
                &format!("admin_page:{}", p["id"]),
            )]);
        }
        let mut nav = vec![];
        if start > 0 {
            nav.push(btn(
                "◀️",
                &format!("admin_pages:{}", start.saturating_sub(30)),
            ));
        }
        if pages.len() > 30 {
            nav.push(btn("▶️", &format!("admin_pages:{}", start + 30)));
        }
        if !nav.is_empty() {
            kb.push(nav);
        }
        kb.push(vec![
            btn("➕ Создать страницу", "admin_ed:new"),
            btn("⬅️ Назад", "admin_bot_settings"),
        ]);
        return Ok((page("📝 Страницы", kb), Value::Null));
    }
    if cmd == "admin_ed:new" {
        return Ok((
            page(
                "Введите имя страницы с префиксом custom_, например custom_help. Используйте строчные латинские буквы, цифры и знак подчёркивания.",
                vec![vec![btn("Отмена", "admin_pages")]],
            ),
            json!({"next":"admin_ed:create"}),
        ));
    }
    let tx = c.transaction()?;
    let mut op = if arg(0) == "admin_page" {
        "show"
    } else {
        arg(1)
    };
    let index = arg(3).parse::<usize>().unwrap_or(0);
    let mut row = if op == "create" {
        let key = s(&msg["text"]).trim();
        require(
            previous["next"] == cmd
                && key.len() <= 42
                && key.starts_with("custom_")
                && key.len() > 7
                && key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
            "invalid_request",
        )?;
        tx.execute(
            "INSERT INTO pages(page_key,text_default,page_kind) VALUES(?1,?1,'custom')",
            [key],
        )?;
        op = "show";
        load(&tx, key)?
    } else {
        load(&tx, if op == "show" { arg(1) } else { arg(2) })?
    };
    let id = n(&row["id"]);
    let back = btn("⬅️ К странице", &format!("admin_page:{id}"));
    let mut fp = fingerprint(&row);
    if op != "show" {
        require(arg(4) == fp, "action_unavailable")?;
    }
    let prompts = [
        ("text", "Отправьте текст страницы с разметкой HTML."),
        ("media", "Отправьте фото, видео, анимацию или документ."),
        (
            "add",
            "Отправьте название, тип и действие через |. Например <code>Поддержка | url | https://example.org</code>. Типы url, web_app, page и internal.",
        ),
        ("name", "Введите название кнопки."),
        ("target", "Укажите новое назначение кнопки."),
        (
            "position",
            "Введите номер строки и столбца через пробел, начиная с 1.",
        ),
    ];
    if let Some((_, prompt)) = prompts.iter().find(|(v, _)| *v == op) {
        let next = format!("admin_ed:put_{op}:{id}:{index}:{fp}");
        return Ok((page(prompt, vec![vec![back]]), json!({"next":next})));
    }
    if op == "confirm" || op == "askremove" {
        let what = if op == "confirm" { "reset" } else { "remove" };
        let next = format!("admin_ed:{what}:{id}:{index}:{fp}");
        return Ok((
            page(
                if what == "reset" {
                    "Сбросить текст, медиа и кнопки этой страницы?"
                } else {
                    "Убрать эту кнопку со страницы?"
                },
                vec![vec![btn("Подтвердить", &next)], vec![back]],
            ),
            json!({"confirm":next}),
        ));
    }
    if op != "show" && op != "button" {
        if matches!(op, "reset" | "remove") {
            require(previous["confirm"] == cmd, "access_denied")?;
        }
        if let Some(key) = op.strip_prefix("put_") {
            require(previous["next"] == cmd, "access_denied")?;
            op = key;
        }
        save(&tx, &row, op, index, msg)?;
        row = load(&tx, s(&row["page_key"]))?;
        fp = fingerprint(&row);
    }
    let action = |op: &str, i: usize| format!("admin_ed:{op}:{id}:{i}:{fp}");
    let layout = buttons(&row);
    let title = if op == "button" {
        let b = layout.get(index).ok_or(Fault("action_unavailable"))?;
        let item = |name: &str, act: &str| btn(name, &action(act, index));
        kb.push(vec![
            item("✏️ Название", "name"),
            item(
                if b["is_hidden"] == true {
                    "Показать"
                } else {
                    "Скрыть"
                },
                "visibility",
            ),
        ]);
        kb.push(vec![
            item("🔵", "primary"),
            item("🟢", "success"),
            item("🔴", "danger"),
            item("⚪", "secondary"),
        ]);
        kb.push(vec![
            item("Расположение", "position"),
            item("Убрать", "askremove"),
        ]);
        if matches!(
            s(&b["action_type"]),
            "url" | "internal" | "page" | "web_app"
        ) {
            kb.push(vec![item("Действие", "target")]);
        }
        if serde_json::from_str::<Vec<Value>>(s(&row["buttons_default"]))?
            .iter()
            .any(|d| d["id"] == b["id"])
        {
            kb.push(vec![item("Восстановить исходную кнопку", "restore")]);
        }
        kb.push(vec![back]);
        format!(
            "{} · {} × {}\n{} · {}",
            html(s(&b["label"])),
            n(&b["row"]) + 1,
            n(&b["col"]) + 1,
            html(s(&b["action_type"])),
            html(s(&b["action_value"]))
        )
    } else {
        kb.push(vec![
            btn("✏️ Текст", &action("text", 0)),
            btn("🖼 Медиа", &action("media", 0)),
            btn("↩️ Сброс", &action("confirm", 0)),
        ]);
        if !s(&row["media"]).is_empty() {
            kb.push(vec![btn("Убрать медиа", &action("clear", 0))]);
        }
        for (i, b) in layout.iter().take(90).enumerate() {
            kb.push(vec![btn(
                &format!(
                    "{} {}",
                    if b["is_hidden"] == true {
                        "🙈"
                    } else {
                        "⌨️"
                    },
                    s(&b["label"])
                ),
                &action("button", i),
            )]);
        }
        kb.push(vec![
            btn("➕ Кнопка", &action("add", 0)),
            btn("⬅️ Назад", "admin_pages"),
        ]);
        format!(
            "<b>{}</b>\n{}",
            html(s(&row["page_key"])),
            html(&s(&row["text"]).chars().take(3000).collect::<String>())
        )
    };
    tx.commit()?;
    Ok((page(&title, kb), Value::Null))
}
pub async fn handle(
    app: &App,
    chat: i64,
    cmd: &str,
    msg: &Value,
    previous: &Value,
) -> Result<Value> {
    let (cmd, msg, prev) = (cmd.to_string(), msg.clone(), previous.clone());
    let (view, state) = db::run(&app.db, move |c| dialog(c, &cmd, &msg, &prev)).await?;
    if !state.is_null() {
        remember(app, chat, state).await;
    }
    Ok(view)
}
#[test]
fn overrides_do_not_drop_other_buttons() -> Result<()> {
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    let main = load(&c, "main")?;
    let original = buttons(&main);
    assert!(original.len() > 1);
    let cmd = format!("admin_ed:primary:{}:1:{}", main["id"], fingerprint(&main));
    let mut edit = main.clone();
    save(&c, &edit, "name", 0, &json!({"text":"New"}))?;
    edit = load(&c, "main")?;
    assert_eq!(buttons(&edit)[0]["label"], "New");
    assert_eq!(buttons(&edit)[1..], original[1..]);
    assert!(dialog(&mut c, &cmd, &Value::Null, &Value::Null).is_err());
    save(&c, &edit, "restore", 0, &Value::Null)?;
    assert_eq!(buttons(&load(&c, "main")?), original);
    assert!(valid_target(&c, "internal", "admin_panel").is_err());
    assert!(valid_target(&c, "web_app", "http://example.org").is_err());
    assert!(valid_target(&c, "url", "javascript:alert()").is_err());
    Ok(())
}
