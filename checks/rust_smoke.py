"""Black-box compatibility checks against a disposable Linux process. Never uses production config."""
import concurrent.futures
import hashlib
import hmac
import json
import os
from pathlib import Path
import secrets
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlencode
from urllib.request import Request, urlopen
from urllib.error import HTTPError

origin = "https://localhost"
bot = "123456:" + secrets.token_urlsafe(32)


class Browser:
    def __init__(self, base):
        self.base = base
        self.cookies = {}
        self.csrf = ""

    def call(self, path, body=None, expected=200, idem="", custom=None):
        headers = {"Content-Type": "application/json", "Origin": origin,
                   "Cookie": "; ".join(k + "=" + v for k, v in self.cookies.items()),
                   "X-CSRF-Token": self.csrf, "Idempotency-Key": idem, **(custom or {})}
        try:
            result = urlopen(Request(self.base + "/api/v1/" + path,
                                     json.dumps(body).encode() if body is not None else None, headers), timeout=30)
        except HTTPError as exc:
            result = exc
        with result:
            data = json.load(result)
            assert result.status == expected, (path, result.status, data.get("code"))
            for line in result.headers.get_all("Set-Cookie", []):
                key, value = line.split(";", 1)[0].split("=", 1)
                self.cookies[key] = value
            self.csrf = self.cookies.get("__Host-yadreno_csrf", "")
            return data


def exercise(base, database):
    a, b = Browser(base), Browser(base)
    assert a.call("bootstrap")["api_version"] == 1
    assert a.call("ui/settings")["language"] == "ru"
    assert a.call("me", expected=401)["code"] == "authentication_required"
    pw = secrets.token_urlsafe(24)
    credentials = {"login": "qa_user", "password": pw}
    a.call("auth/register", credentials, expected=403, custom={"Origin": "https://example.invalid"})
    new = a.call("auth/register", {**credentials, "confirm_password": pw, "accept_terms": True})
    uid = new["account_id"]
    assert a.call("me")["account_id"] == uid
    a.call("auth/logout", {}, expected=403, custom={"X-CSRF-Token": "bad"})
    a.call("auth/logout", {})
    a.call("auth/login", {**credentials, "password": "no"}, expected=401)
    assert a.call("auth/login", credentials)["account_id"] == uid
    b.call("auth/password/reset", {**credentials, "code": new["recovery_code"]})
    b.call("auth/password/reset", {**credentials, "code": new["recovery_code"]}, expected=401)
    a.call("me", expected=401)
    a.call("auth/login", credentials)
    fields = {"user": json.dumps({"id": 481, "first_name": "QA"}), "auth_date": str(int(time.time()))}
    key = hmac.digest(b"WebAppData", bot.encode(), "sha256")
    fields["hash"] = hmac.digest(key, "\n".join(f"{k}={v}" for k, v in sorted(fields.items())).encode(), "sha256").hex()
    b.call("auth/telegram", {"init_data": urlencode(fields) + "&user=1"}, expected=401)
    assert b.call("auth/telegram", {"init_data": urlencode(fields)})["source"] == "mini_app"
    assert b.call("me")["telegram_id"] == 481
    with sqlite3.connect(database) as db:
        db.execute("INSERT INTO tariffs(name,duration_days,group_id,price_minor,max_ips) VALUES('QA',3,1,100,2)")
        db.execute("UPDATE trial_offers SET tariff_id=2,is_enabled=1 WHERE id=1")
        if "QA_XUI_TOKEN_FILE" in os.environ:
            auth = Path(os.environ["QA_XUI_TOKEN_FILE"]).read_text().split(":", 1)[1].strip()
            db.execute("""INSERT INTO servers(name,host,port,web_base_path,login,password,protocol,api_token,panel_version,selected_inbound_ids)
                       VALUES('Local','127.0.0.1',19245,'/qa/','','','http',?,'3.12.0','[1]')""", (auth,))
            db.execute("INSERT INTO server_groups VALUES(1,1)")
            db.execute("UPDATE tariffs SET traffic_limit_gb=1 WHERE id=2")
    assert a.call("trial-offers")["offers"][0]["eligible"]
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        results = list(pool.map(lambda _: a.call("trials/1/activate", {}, idem="user-1-activation"), range(8)))
    assert len({r["key_id"] for r in results}) == 1
    assert len(a.call("subscriptions")["items"]) == 1
    assert not a.call("trial-offers")["offers"][0]["eligible"]
    b.call("subscriptions/1", expected=404)
    b.call("subscriptions/1/access", expected=404)
    b.call("subscriptions/1/rename", {"name": "other"}, expected=404, idem="b-rename")
    a.call("subscriptions/1/rename", {"name": "phone"}, idem="rename")
    assert a.call("subscriptions/1")["name"] == "phone"
    for path in ["subscriptions/1/history", "payments", "balance", "catalog", "help", "referrals"]:
        a.call(path)
    print("Web, CSRF, password rotation, Telegram HMAC, ownership, 8 concurrent trial requests passed")
    if "QA_XUI_TOKEN_FILE" in os.environ:
        assert a.call("subscriptions/1")["state"] == "active", results[0]["state"]
        old = a.call("subscriptions/1/access")
        t = old["client_import_url"].split("token=")[1]
        assert a.call("client-import/resolve", {"token": t, "client": "happ"})["url"] == old["url"]
        replace = a.call("subscriptions/1/replace", {"server_id": 1}, idem="replace")
        assert replace == a.call("subscriptions/1/replace", {"server_id": 1}, idem="replace")
        assert old["url"] != a.call("subscriptions/1/access")["url"]
        print("3x-ui creation, signed client handoff, replacement and replay passed")
        with sqlite3.connect(database) as db:
            db.execute("UPDATE settings SET value='1' WHERE key='referral_enabled'")
            db.execute("UPDATE settings SET value='balance' WHERE key='referral_reward_type'")
            db.execute("UPDATE users SET personal_balance=500 WHERE id=(SELECT user_id FROM vpn_keys WHERE id=1)")
        quote = a.call("quotes", {"purpose":"key_renewal", "key_id":1, "payment_type":"balance", "tariff_id":2}, idem="quote-renew")
        body = {"quote_id":quote["quote_id"]}
        order = a.call("orders",body,idem="renew-key")
        assert order["fulfillment_status"] == "completed" and order["status"] == "paid"
        assert a.call("orders",body,idem="renew-key")["order_id"] == order["order_id"]
        assert a.call("subscriptions/1")["traffic"]["limit_bytes"] == 2147483648
        with sqlite3.connect(database) as db:
            assert db.execute("SELECT personal_balance FROM users JOIN vpn_keys ON vpn_keys.user_id=users.id WHERE vpn_keys.id=1").fetchone() == (400,)
        print("Balance renewal, cumulative quota and duplicate order passed")
        current = a.call("subscriptions/1/access")["url"]
        assert a.call("subscription-imports", {"url": current})["key_ids"] == [1]
        assert b.call("subscription-imports", {"url": current}, expected=409)["code"] == "subscription_owned"
        a.call("subscription-imports", {"url": "https://example.invalid/s/abc"}, expected=404)
        sub = secrets.token_hex(16)
        panel_name = "external_" + secrets.token_hex(8)
        client = {"email": panel_name, "subId": sub, "limitIp": 2, "enable": True,
                  "totalGB": 1073741824, "expiryTime": int(time.time() + 86400) * 1000}
        with urlopen(Request("http://127.0.0.1:19245/qa/panel/api/clients/add",
                             json.dumps({"client": client, "inboundIds": [1]}).encode(),
                             {"Authorization": "Bearer " + auth, "Content-Type": "application/json"})) as r:
            assert json.load(r)["success"]
        url = current.rsplit("/", 1)[0] + "/" + sub
        attached = a.call("subscription-imports", {"url": url})
        assert attached == {"state": "completed", "key_ids": [2], "groups": []}, attached
        assert a.call("subscription-imports", {"url": url}) == attached
        assert a.call("subscriptions/2/access")["url"] == url
        with sqlite3.connect(database) as db:
            name, limit = db.execute("SELECT panel_email, traffic_limit FROM vpn_keys WHERE id=2").fetchone()
            assert name.startswith("site_") and limit == 1073741824
        print("Import of external client, identity rename, ownership checks and repeat passed")
        with sqlite3.connect(database) as db:
            db.execute("INSERT INTO tariff_groups(id,name,subscription_parent_group_id) VALUES(2,'addon',1)")
            db.execute("INSERT INTO tariffs(id,name,duration_days,group_id) VALUES(3,'extra',7,2)")
            db.execute("UPDATE vpn_keys SET tariff_id=3 WHERE id=2")
        assert [x["id"] for x in a.call("subscriptions/2/host-candidates")["hosts"]] == [1]
        b.call("subscriptions/2/host", {"host_id": 1}, idem="bind", expected=404)
        bind = a.call("subscriptions/2/host", {"host_id": 1}, idem="bind")
        assert bind["ok"] and a.call("subscriptions/2/host", {"host_id": 1}, idem="bind") == bind
        with sqlite3.connect(database) as db:
            status = db.execute("SELECT state FROM subscription_composition_sync WHERE host_key_id=1").fetchone()
            assert status == ("synced",), status
        print("3x-ui composition, ownership and replay passed")
    return a


def main():
    with tempfile.TemporaryDirectory() as work:
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        base = f"http://127.0.0.1:{port}"
        config = {"bot_token": bot, "admin_ids": [1], "language": "ru", "database": "data/vpn_bot.db",
                  "telegram_api": ["https://api.telegram.org"], "telegram_oauth": ["https://oauth.telegram.org"],
                  "web_origin": origin, "web_port": port}
        Path(work, "rust-config.json").write_text(json.dumps(config))
        for attempt in range(2):
            process = subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--offline"], cwd=work)
            try:
                for _ in range(150):
                    if process.poll() is not None:
                        raise RuntimeError("exited before readiness")
                    try:
                        with urlopen(base + "/health", timeout=1) as r:
                            assert json.load(r)["ready"]
                        break
                    except OSError:
                        time.sleep(.1)
                if not attempt:
                    a = exercise(base, Path(work, "data/vpn_bot.db"))
                else:
                    assert a.call("subscriptions/1")["name"] == "phone"
                    print("Restart preserved account, session and subscription")
            finally:
                process.terminate()
                process.wait(timeout=15)


if __name__ == "__main__":
    main()
