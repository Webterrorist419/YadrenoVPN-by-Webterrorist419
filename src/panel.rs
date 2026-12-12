use crate::*;
use std::collections::BTreeSet;
const ERR: &str = "panel_unavailable";
pub fn encode(v: &str) -> String {
    url::form_urlencoded::byte_serialize(v.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}
pub fn truth(v: &Value) -> bool {
    *v == true || *v == 1 || matches!(s(v), "true" | "1")
}
pub fn integer(v: &Value) -> i64 {
    v.as_i64().or_else(|| s(v).parse().ok()).unwrap_or_default()
}
pub fn selected(server: &Value, item: &Value) -> Result<bool> {
    if !server["selected_inbound_ids"].is_null() {
        let ids: Vec<i64> = serde_json::from_str(s(&server["selected_inbound_ids"]))?;
        require(ids.iter().all(|i| *i > 0), ERR)?;
        return Ok(ids.contains(&n(&item["id"])));
    }
    let Some(group) = server["inbound_group_id"].as_i64() else {
        return Ok(true);
    };
    let tag = s(&item["tag"]);
    let mut rest = tag;
    while let Some((head, end)) = rest.rsplit_once("--") {
        let Ok(num) = end.parse::<i64>() else { break };
        if num == group {
            return Ok(true);
        }
        rest = head;
    }
    Ok(false)
}
pub fn regular(item: &Value) -> bool {
    !s(&item["protocol"]).eq_ignore_ascii_case("mtproto")
        && !s(&item["remark"]).trim_start().starts_with("--!")
}
pub fn targets(server: &Value, items: &[Value]) -> Result<BTreeSet<i64>> {
    let mut ids = BTreeSet::new();
    for x in items {
        if truth(&x["enable"]) && regular(x) && selected(server, x)? && n(&x["id"]) > 0 {
            ids.insert(n(&x["id"]));
        }
    }
    Ok(ids)
}
pub async fn server(app: &App, id: i64) -> Result<Value> {
    db::run(&app.db, move |c| {
        let v = one(c, "SELECT * FROM servers WHERE id=?", [id])?;
        require(!v.is_null(), ERR)?;
        Ok(v)
    })
    .await
}
pub struct Panel {
    client: reqwest::Client,
    base: String,
    pub server: Value,
    csrf: String,
    auth: String,
}
impl Panel {
    pub async fn connect(app: &App, server: Value) -> Result<Self> {
        let path = s(&server["web_base_path"]).trim_matches('/');
        let base = format!(
            "{}://{}:{}/{}",
            s(&server["protocol"]),
            s(&server["host"]),
            n(&server["port"]),
            path
        )
        .trim_end_matches('/')
        .to_string();
        imports::validate(&base)?;
        let auth = s(&server["api_token"]).to_string();
        let mut panel = Self {
            client: app.http.clone(),
            base,
            server,
            csrf: String::new(),
            auth,
        };
        if panel.auth.is_empty() {
            require(!s(&panel.server["login"]).is_empty(), ERR)?;
            panel.client = reqwest::Client::builder()
                .cookie_store(true)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(15))
                .build()?;
            panel.csrf = s(&panel.call("GET", "/csrf-token", Value::Null).await?).to_string();
            require(!panel.csrf.is_empty(), ERR)?;
            panel
                .call(
                    "POST",
                    "/login",
                    json!({"username":panel.server["login"],"password":panel.server["password"]}),
                )
                .await?;
        }
        Ok(panel)
    }
    pub async fn backup(&self, path: &Path) -> Result<&'static str> {
        use tokio::io::AsyncWriteExt;
        let mut req = self
            .client
            .get(format!("{}/panel/api/server/getDb", self.base))
            .timeout(std::time::Duration::from_secs(120))
            .header("X-Requested-With", "XMLHttpRequest")
            .header("Accept", "application/octet-stream");
        if !self.auth.is_empty() {
            req = req.bearer_auth(&self.auth)
        }
        let mut response = req.send().await?.error_for_status()?;
        let mut file = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .await?;
        let mut header = vec![];
        let mut total = 0;
        while let Some(chunk) = response.chunk().await? {
            total += chunk.len();
            require(total <= 1024 * 1024 * 1024, ERR)?;
            header.extend_from_slice(&chunk[..(16 - header.len()).min(chunk.len())]);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        if header == b"SQLite format 3\0" {
            Ok("db")
        } else if header.starts_with(b"PGDMP") {
            Ok("dump")
        } else {
            bail!(Fault(ERR))
        }
    }
    pub fn endpoint(server: &Value) -> String {
        format!(
            "{}://{}:{}/{}",
            server["protocol"]
                .as_str()
                .unwrap_or("https")
                .to_lowercase(),
            s(&server["host"]).to_lowercase(),
            n(&server["port"]),
            s(&server["web_base_path"]).trim_matches('/')
        )
        .trim_end_matches('/')
        .to_owned()
    }
    pub async fn call(&self, method: &str, path: &str, payload: Value) -> Result<Value> {
        let mut req = self
            .client
            .request(method.parse()?, format!("{}{path}", self.base))
            .timeout(std::time::Duration::from_secs(15))
            .header("Accept", "application/json")
            .header("X-Requested-With", "XMLHttpRequest");
        if !self.auth.is_empty() {
            req = req.bearer_auth(&self.auth)
        }
        if !self.csrf.is_empty() {
            req = req.header("X-CSRF-Token", &self.csrf)
        }
        if !payload.is_null() {
            req = req.json(&payload)
        }
        let response = req.send().await.map_err(|_| Fault(ERR))?;
        let status = response.status();
        let result = response.json::<Value>().await.map_err(|_| Fault(ERR))?;
        if path.starts_with("/panel/api/clients/get/") && result["success"] == false {
            let msg = s(&result["msg"]).to_lowercase();
            if ["not found", "does not exist", "no such client", "не найден"]
                .iter()
                .any(|e| msg.contains(e))
            {
                return Ok(Value::Null);
            }
        }
        require(status.is_success() && result["success"] == true, ERR)?;
        Ok(result["obj"].clone())
    }
    pub async fn inbounds(&self) -> Result<Vec<Value>> {
        let items = self
            .call("GET", "/panel/api/inbounds/list", Value::Null)
            .await?;
        Ok(items.as_array().ok_or(Fault(ERR))?.clone())
    }
    pub async fn record(&self, email: &str) -> Result<Value> {
        require(!email.is_empty(), ERR)?;
        self.call(
            "GET",
            &format!("/panel/api/clients/get/{}", encode(email)),
            Value::Null,
        )
        .await
    }
    pub fn client(v: &Value) -> &Value {
        v.get("client").filter(|x| x.is_object()).unwrap_or(v)
    }
    pub fn ids(v: &Value) -> BTreeSet<i64> {
        v.get("inboundIds")
            .or_else(|| Self::client(v).get("inboundIds"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(integer)
            .collect()
    }
    pub async fn sync(&self, email: &str, sub: &str) -> Result<()> {
        let desired = targets(&self.server, &self.inbounds().await?)?;
        let v = self.record(email).await?;
        require(!sub.is_empty() && Self::client(&v)["subId"] == sub, ERR)?;
        let old = Self::ids(&v);
        for (verb, ids) in [
            ("attach", desired.difference(&old)),
            ("detach", old.difference(&desired)),
        ] {
            for id in ids {
                self.call(
                    "POST",
                    &format!("/panel/api/clients/{}/{verb}", encode(email)),
                    json!({"inboundIds":[id]}),
                )
                .await?;
            }
        }
        require(Self::ids(&self.record(email).await?) == desired, ERR)
    }
    pub async fn add(
        &self,
        email: &str,
        sub: &str,
        k: &Value,
        tg: i64,
        hwid: bool,
    ) -> Result<Value> {
        let targets = targets(&self.server, &self.inbounds().await?)?;
        require(!targets.is_empty(), "server_unavailable")?;
        let expiry = if let Some(ms) = k["first_use_duration_ms"].as_i64() {
            require(
                api::version(s(&self.server["panel_version"])) >= [3, 5, 0],
                "server_unavailable",
            )?;
            if n(&k["panel_term_expiry_ms"]) > 0 {
                n(&k["panel_term_expiry_ms"])
            } else {
                -ms
            }
        } else {
            n(&k["deadline"]) * 1000
        };
        let devices = k["max_ips_override"]
            .as_i64()
            .unwrap_or(n(&k["max_ips"]))
            .max(0);
        let mut payload = json!({"email":email,"password":uuid::Uuid::new_v4().simple().to_string(),"auth":uuid::Uuid::new_v4().simple().to_string(),"totalGB":k["traffic_limit_override"].as_i64().unwrap_or(n(&k["traffic_limit"])),"expiryTime":expiry,"enable":true,"limitIp":if hwid{0}else{devices},"tgId":tg,"subId":sub,"reset":0});
        if api::version(s(&self.server["panel_version"])) >= [3, 7, 0] {
            payload["limitHwid"] = json!(if hwid { devices } else { 0 });
        }
        let result = self
            .call(
                "POST",
                "/panel/api/clients/add",
                json!({"client":payload,"inboundIds":targets}),
            )
            .await;
        let v = self.record(email).await?;
        if v.is_null() {
            result?;
            bail!(Fault(ERR))
        }
        let client = Self::client(&v);
        require(
            client["subId"] == sub && client["email"] == email && truth(&client["enable"]),
            ERR,
        )?;
        if Self::ids(&v) != targets {
            self.sync(email, sub).await?;
        }
        Ok(client.clone())
    }
    pub async fn renew(&self, key: &Value) -> Result<()> {
        require(key["first_use_duration_ms"].is_null(), "action_unavailable")?;
        self.update_access(key, true).await
    }
    pub async fn update_access(&self, key: &Value, plan: bool) -> Result<()> {
        let email = s(&key["panel_email"]);
        let record = self.record(email).await?;
        let client = Self::client(&record);
        if record.is_null() && key["is_banned"] == 1 && !plan {
            return Ok(());
        }
        require(
            !client.is_null()
                && client["subId"] == key["sub_id"]
                && !s(&client["subId"]).is_empty()
                && client["email"] == email,
            ERR,
        )?;
        let mut payload = json!({});
        for field in [
            "email",
            "security",
            "limitIp",
            "limitHwid",
            "tgId",
            "subId",
            "comment",
            "reset",
            "resetDay",
            "resetWeekday",
            "resetMax",
            "group",
            "password",
            "auth",
            "flow",
            "secret",
            "adTag",
            "reverse",
        ] {
            if let Some(value) = client.get(field) {
                payload[field] = value.clone();
            }
        }
        payload["id"] = client.get("uuid").unwrap_or(&client["id"]).clone();
        payload["expiryTime"] = if plan {
            json!(n(&key["deadline"]) * 1000)
        } else {
            client["expiryTime"].clone()
        };
        let limit = n(&key["traffic_limit"]);
        let cap = limit.saturating_sub(n(&key["carried"]));
        require(!plan || limit == 0 || cap > 0, ERR)?;
        payload["totalGB"] = if plan {
            json!(if limit > 0 { cap } else { 0 })
        } else {
            client["totalGB"].clone()
        };
        let expiry = payload["expiryTime"].as_i64().ok_or(Fault(ERR))?;
        let valid = expiry <= 0 || expiry > now() * 1000;
        let enabled =
            key["is_banned"] != 1 && valid && (limit == 0 || limit > n(&key["traffic_used"]));
        if let Some(hwid) = key["hwid"].as_bool() {
            require(
                !hwid || api::version(s(&self.server["panel_version"])) >= [3, 7, 0],
                ERR,
            )?;
            let limit = key["max_ips_override"]
                .as_i64()
                .unwrap_or(n(&key["max_ips"]));
            payload["limitIp"] = json!(if hwid { 0 } else { limit });
            if api::version(s(&self.server["panel_version"])) >= [3, 7, 0] {
                payload["limitHwid"] = json!(if hwid { limit } else { 0 });
            }
        }
        if !plan
            && truth(&client["enable"]) == enabled
            && n(&payload["limitIp"]) == n(&client["limitIp"])
            && n(&payload["limitHwid"]) == n(&client["limitHwid"])
        {
            return Ok(());
        }
        payload["enable"] = json!(enabled);
        let ids = Self::ids(&record)
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let path = format!(
            "/panel/api/clients/update/{}?inboundIds={ids}",
            encode(email)
        );
        self.call("POST", &path, payload.clone()).await?;
        let fresh = self.record(email).await?;
        let actual = Self::client(&fresh);
        require(
            actual["subId"] == key["sub_id"]
                && actual["expiryTime"] == payload["expiryTime"]
                && actual["totalGB"] == payload["totalGB"]
                && truth(&actual["enable"]) == enabled
                && n(&actual["limitIp"]) == n(&payload["limitIp"])
                && n(&actual["limitHwid"]) == n(&payload["limitHwid"])
                && Self::ids(&fresh) == Self::ids(&record),
            ERR,
        )
    }
    pub async fn remove(&self, email: &str, sub: &str) -> Result<()> {
        let v = self.record(email).await?;
        if v.is_null() {
            return Ok(());
        }
        require(!sub.is_empty() && Self::client(&v)["subId"] == sub, ERR)?;
        self.call(
            "POST",
            &format!("/panel/api/clients/del/{}", encode(email)),
            Value::Null,
        )
        .await?;
        require(self.record(email).await?.is_null(), ERR)
    }
    pub async fn subscription(&self, sub: &str) -> Result<String> {
        require(
            !sub.is_empty()
                && sub
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b)),
            "action_unavailable",
        )?;
        let options = self
            .call("POST", "/panel/api/setting/all", Value::Null)
            .await?;
        require(truth(&options["subEnable"]), ERR)?;
        let mut base = s(&options["subURI"])
            .trim()
            .trim_end_matches('/')
            .to_string();
        if base.is_empty() {
            let mut domain = s(&options["subDomain"]);
            if domain.is_empty() {
                domain = s(&self.server["host"]);
            }
            let https =
                !s(&options["subKeyFile"]).is_empty() && !s(&options["subCertFile"]).is_empty();
            let port = integer(&options["subPort"]);
            let suffix = if port == 0 || port == if https { 443 } else { 80 } {
                String::new()
            } else {
                format!(":{port}")
            };
            base = format!(
                "{}://{domain}{suffix}/{}",
                if https { "https" } else { "http" },
                s(&options["subPath"]).trim_matches('/')
            );
        }
        let url = format!("{}/{sub}", base.trim_end_matches('/'));
        imports::validate(&url)?;
        Ok(url)
    }
    pub async fn devices(&self, email: &str, device: Option<i64>) -> Result<Value> {
        require(
            !email.is_empty() && api::version(s(&self.server["panel_version"])) >= [3, 7, 0],
            "action_unavailable",
        )?;
        let path = format!("/panel/api/clients/hwids/{}", encode(email));
        if let Some(id) = device {
            require(id > 0, "invalid_request")?;
            self.call("DELETE", &format!("{path}/{id}"), Value::Null)
                .await?;
            return Ok(json!({"deleted":true,"state":"completed"}));
        }
        let raw = self.call("POST", &path, Value::Null).await?;
        let items:Vec<_>=raw.as_array().ok_or(Fault(ERR))?.iter().map(|d|json!({
            "id":integer(&d["id"]).to_string(),"first_seen":d["firstSeen"],"last_seen":d["lastSeen"],"user_agent":s(&d["userAgent"]),"device_os":s(&d["deviceOs"]),"os_version":s(&d["osVersion"]),"device_model":s(&d["deviceModel"])
        })).collect();
        Ok(json!({"devices":items}))
    }
    pub async fn refresh(&self, app: &App, key: &Value) -> Result<()> {
        traffic::snapshot(self, app, key).await?;
        Ok(())
    }
}
#[test]
fn checkboxes() -> Result<()> {
    let items = vec![
        json!({"id":1,"enable":true,"tag":"x--2"}),
        json!({"id":2,"enable":true,"tag":"anything"}),
        json!({"id":3,"enable":true,"protocol":"mtproto"}),
    ];
    assert_eq!(
        targets(
            &json!({"selected_inbound_ids":"[2,3]","inbound_group_id":2}),
            &items
        )?,
        BTreeSet::from([2])
    );
    assert!(targets(&json!({"selected_inbound_ids":"[]"}), &items)?.is_empty());
    assert_eq!(
        targets(&json!({"inbound_group_id":2}), &items)?,
        BTreeSet::from([1])
    );
    Ok(())
}
