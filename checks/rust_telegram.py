"""Local loopback Telegram fixture. No external webhook or bot token is used."""
import json
import os
import queue
import secrets
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.request import Request, urlopen


incoming = queue.Queue()
outgoing = queue.Queue()


class Telegram(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        method = self.path.rsplit("/", 1)[-1]
        data = self.rfile.read(int(self.headers["Content-Length"]))
        args = json.loads(data) if "application/json" in self.headers["Content-Type"] else {}
        result = True
        if method == "getMe":
            result = {"id": 123456, "username": "FixtureBot", "is_bot": True}
        elif method == "getUpdates":
            try:
                result = [incoming.get(timeout=.25)]
            except queue.Empty:
                result = []
        elif method == "createInvoiceLink":
            outgoing.put((method,args))
            result = "https://t.me/$test-" + args["payload"]
        elif method != "answerCallbackQuery":
            outgoing.put((method, args))
            result = {"message_id": 8}
        response = json.dumps({"ok": True, "result": result}).encode()
        try:
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(response)))
            self.end_headers()
            self.wfile.write(response)
        except (BrokenPipeError, ConnectionResetError):
            # A terminated poll must not consume updates intended for the new process.
            if method == "getUpdates" and result:
                incoming.put(result[0])


def update(i, uid, value):
    sender = {"id": uid, "first_name": "<test>", "username": "qa_user"}
    message = {"message_id": i, "from": sender, "chat": {"type": "private", "id": uid}}
    if value.startswith("/"):
        item = {"message": {**message, "text": value}}
    else:
        item = {"callback_query": {"id": str(i), "message": message, "from": sender, "data": value}}
    incoming.put({"update_id": i, **item})


def screen(i, uid, value):
    update(i, uid, value)
    method, response = outgoing.get(timeout=15)
    assert response["chat_id"] == uid
    buttons = [b for row in response["reply_markup"]["inline_keyboard"] for b in row]
    return response["text"], {x.get("callback_data", x.get("text")): x for x in buttons}


def run(executable, fixture):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    with tempfile.TemporaryDirectory() as work:
        cfg = {"language": "ru", "admin_ids": [1], "bot_token": "123456:" + secrets.token_urlsafe(),
               "telegram_api": ["http://127.0.0.1:" + str(fixture.server_port)],
               "telegram_oauth": ["https://oauth.telegram.org"], "web_port": port,
               "database": "data/vpn_bot.db"}
        Path(work, "rust-config.json").write_text(json.dumps(cfg))
        process = subprocess.Popen([str(Path(executable).resolve())], cwd=work)
        try:
            for _ in range(100):
                assert process.poll() is None
                try:
                    with urlopen(f"http://127.0.0.1:{port}/health") as r:
                        assert json.load(r)["ready"]
                        break
                except OSError:
                    time.sleep(.1)
            _, main = screen(1, 2, "/start")
            assert main["cmd_my_keys"]["style"] == "primary"
            assert main["cmd_buy"]["style"] == "primary"
            assert "admin_panel" not in main
            update(2, 2, "admin_panel")
            _, admin = screen(3, 1, "/admin")
            assert "admin_users" in admin and "admin_payments" in admin
            _, settings = screen(4, 1, "admin_bot_settings")
            assert "admin_pages" in settings
            assert "cmd_back_main" in screen(5, 2, "cmd_my_keys")[1]
            print("Telegram getMe, polling, /start, keyboard colors and admin isolation passed")
            assert "admin_cfg:open:0" in screen(260,1,"admin_cfg:list")[1]
            screen(261,1,"admin_cfg:open:10")
            def message(i,uid,text):
                incoming.put({"update_id":i,"message":{"message_id":i,"from":{"id":uid},"chat":{"id":uid,"type":"private"},"text":text}})
                return outgoing.get(timeout=10)[1]
            assert "✅" in message(262,1,json.dumps({"message_text":"Menu","rows":[[{"label":"Keys","command":"/my_keys"}]]}))["text"]
            update(263,2,"/start")
            assert outgoing.get(timeout=10)[1]["reply_markup"]["keyboard"][0][0]["text"]=="Keys"
            assert outgoing.get(timeout=10)[1]["reply_markup"]["inline_keyboard"]
            assert message(264,2,"Keys")["text"]==screen(265,2,"/mykeys")[0]
            screen(266,1,"admin_cfg:open:10")
            assert "✅" in message(267,1,"-")["text"]
            print("Persistent reply keyboard, aliases and live removal passed")
            screen(271,2,"/support")
            incoming.put({"update_id":272,"message":{"message_id":272,"chat":{"id":2,"type":"private"},"from":{"id":2},"text":"Help"}})
            assert outgoing.get(timeout=10)[0]=="copyMessage"
            assert outgoing.get(timeout=10)[1]["reply_markup"]["inline_keyboard"][0][0]["callback_data"]=="admin_reply:1"
            assert outgoing.get(timeout=10)[1]["chat_id"]==2
            assert "admin_ticket:view:1:0" in screen(273,1,"admin_ticket:list")[1]
            screen(274,1,"admin_reply:1")
            copy=message(275,1,"Answer")
            assert copy["chat_id"]==2 and copy["reply_markup"]["inline_keyboard"][0][0]["callback_data"]=="support_reply:1"
            assert "✅" in outgoing.get(timeout=10)[1]["text"]
            assert "Answer" in screen(276,1,"admin_ticket:view:1:0")[0]
            screen(277,1,"admin_ticket:close:1")
            with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                assert db.execute("SELECT status,assigned_admin_id FROM support_threads").fetchone()==("closed",1)
                assert db.execute("SELECT count(*) FROM support_messages").fetchone()==(2,)
            print("Support ticket, exclusive assignment, reply, history and closure passed")
            assert "admin_filters:0" in screen(200, 1, "admin_users")[1]
            assert "admin_filters:256" in screen(201, 1, "admin_filters:0")[1]
            assert "admin_users:0:64" in screen(202, 1, "admin_filters:64")[1]
            assert "admin_audience:2" in screen(203, 1, "admin_broadcast")[1]
            assert "admin_compose:3" not in screen(204, 1, "admin_audience:3")[1]
            assert "admin_compose:2" in screen(205, 1, "admin_audience:2")[1]
            with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                db.execute("UPDATE users SET is_bot_blocked=1 WHERE telegram_id=2")
            screen(206, 1, "admin_compose:2")
            incoming.put({"update_id":207,"message":{"message_id":207, "from":{"id":1},
                          "chat":{"id":1,"type":"private"}, "text":"local preview only"}})
            method, preview = outgoing.get(timeout=10)
            assert method == "copyMessage" and preview["chat_id"] == 1
            confirmation = outgoing.get(timeout=10)[1]
            assert "Получателей 1" in confirmation["text"]
            button = confirmation["reply_markup"]["inline_keyboard"][0][0]["callback_data"]
            assert button.startswith("admin_send:")
            update(208, 1, button)
            sent = [outgoing.get(timeout=10) for _ in range(3)]
            assert [data["chat_id"] for method,data in sent if method=="copyMessage"] == [1]
            assert any("Доставлено 1" in data.get("text","") for _,data in sent)
            with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                db.execute("UPDATE users SET is_bot_blocked=0 WHERE telegram_id=2")
            print("Directory filters, broadcast preview, confirmation and blocked recipient exclusion passed")
            _, page_buttons = screen(209,1,"admin_page:main")
            item = next(k for k,v in page_buttons.items() if k.startswith("admin_ed:button:") and "Подписки" in v["text"])
            _, editing = screen(210,1,item)
            rename = next(k for k in editing if k.startswith("admin_ed:name:"))
            screen(211,1,rename)
            incoming.put({"update_id":212,"message":{"message_id":212,"from":{"id":1},
                         "chat":{"id":1,"type":"private"},"text":"Мои тестовые подписки"}})
            assert outgoing.get(timeout=10)[1]["chat_id"] == 1
            _, modified = screen(213,2,"/start")
            assert modified["cmd_my_keys"]["text"] == "Мои тестовые подписки"
            assert modified["cmd_buy"] == main["cmd_buy"]
            _, saved = screen(214,1,"admin_page:main")
            question = next(k for k in saved if k.startswith("admin_ed:confirm:"))
            _, pending = screen(215,1,question)
            screen(216,1,next(k for k in pending if k.startswith("admin_ed:reset:")))
            assert screen(217,2,"/start")[1]["cmd_my_keys"] == main["cmd_my_keys"]
            print("Page editor, selective override and confirmed restore passed")
            if "QA_XUI_TOKEN_FILE" in os.environ:
                with sqlite3.connect(Path(work, "data/vpn_bot.db")) as db:
                    auth = Path(os.environ["QA_XUI_TOKEN_FILE"]).read_text().split(":", 1)[1].strip()
                    db.execute("""INSERT INTO servers(name,host,port,web_base_path,login,password,protocol,api_token,panel_version,selected_inbound_ids)
                       VALUES('Local','127.0.0.1',19245,'/qa/','','','http',?,'3.12.0','[]')""",(auth,))
                    db.execute("INSERT INTO server_groups VALUES(1,1)")
                    db.execute("INSERT INTO tariffs(name,duration_days,group_id,price_minor,max_ips) VALUES('QA',3,1,100,2)")
                    db.execute("UPDATE trial_offers SET tariff_id=2,is_enabled=1 WHERE id=1")
                assert "admin_field:capacity:1" in screen(225,1,"admin_server:1")[1]
                assert "admin_field:devices:2" in screen(226,1,"admin_tariff:2")[1]
                for i, action, content in [(227,"capacity:1","11"),(229,"devices:2","3"),(231,"connection:1","Local | http://127.0.0.1:19245/qa/ | "+auth+" | 3.12.0")]:
                    screen(i,1,"admin_field:"+action)
                    incoming.put({"update_id":i+1, "message":{"message_id":i+1,"from":{"id":1},
                                  "chat":{"id":1,"type":"private"},"text":content}})
                    if action=="connection:1":
                        assert outgoing.get(timeout=10)[0]=="deleteMessage"
                    view = outgoing.get(timeout=10)[1]
                    assert "сохранены" in view["text"] and auth not in str(view)
                with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                    assert db.execute("SELECT max_users FROM servers WHERE id=1").fetchone()==(11,)
                    assert db.execute("SELECT max_ips FROM tariffs WHERE id=2").fetchone()==(3,)
                print("Editing capacity, devices and validated panel credentials passed")
                assert "admin_cfg:sync:1" in screen(268,1,"admin_cfg:check:1")[1]
                assert "✅" in screen(269,1,"admin_cfg:set:0:hwid")[0]
                _, ids = screen(6,1,"admin_inbounds:1")
                assert "⬜" in ids["admin_select:1:1"]["text"]
                _, selected = screen(7,1,"admin_select:1:1")
                assert "☑" in selected["admin_select:1:1"]["text"]
                screen(8,1,"admin_save:1")
                assert "activate:1" in screen(9,2,"cmd_trial")[1]
                update(10,2,"activate:1")
                assert outgoing.get(timeout=15)[0] == "sendPhoto"
                assert "key:1" in screen(11,2,"cmd_my_keys")[1]
                assert "replace:1" in screen(12,2,"key:1")[1]
                assert "confirm:1:1" in screen(13,2,"replace:1")[1]
                assert "recreate:1:1" in screen(14,2,"confirm:1:1")[1]
                text, buttons = screen(15,2,"recreate:1:1")
                assert "http" not in text and "QR" not in text
                assert any(x.get("url") and x.get("style")=="success" for x in buttons.values())
                print("Admin inbound selection, trial QR and QR-free replacement passed")
                with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                    db.execute("UPDATE settings SET value='1' WHERE key='stars_enabled'")
                assert "tariff:0:2" in screen(16, 2, "cmd_buy")[1]
                assert "pay:0:2:stars" in screen(17, 2, "tariff:0:2")[1]
                update(18, 2, "pay:0:2:stars")
                method, invoice = outgoing.get(timeout=10)
                assert method == "sendInvoice" and invoice["currency"] == "XTR", method
                price = invoice["prices"][0]["amount"]
                receipt = {"invoice_payload": invoice["payload"], "currency": "XTR", "total_amount": price}
                for i, amount in [(19, price+1), (20,price)]:
                    incoming.put({"update_id": i, "pre_checkout_query": dict(receipt, **{
                        "from": {"id": 2}, "id": str(i), "total_amount": amount})})
                    method, answer = outgoing.get(timeout=10)
                    assert method == "answerPreCheckoutQuery" and answer["ok"] == (amount==price)
                for i in [21,22]:
                    incoming.put({"update_id": i, "message": {
                        "message_id": i, "chat": {"id": 2, "type": "private"},
                        "from": {"id": 2, "username": "qa_user"}, "successful_payment": dict(
                            receipt, telegram_payment_charge_id="local-stars-receipt")}})
                    assert outgoing.get(timeout=15)[0] == "sendPhoto"
                with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                    assert db.execute("SELECT count(*) FROM vpn_keys").fetchone() == (2,)
                    assert db.execute("SELECT status FROM payments WHERE order_id=?", (invoice["payload"],)).fetchone() == ("paid",)
                    assert db.execute("SELECT provider_id,provider_payment_id,status FROM payment_provider_orders WHERE order_id=?", (invoice["payload"],)).fetchone() == ("stars","local-stars-receipt","succeeded")
                print("Stars invoice, invalid amount rejection and duplicate confirmation passed")
                with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                    for key,value in [("referral_enabled","1"),("referral_reward_type","balance"),("cards_enabled","1"),("cards_provider_token","qa-token"),("cards_currency","RUB"),("cards_yookassa_receipt","1")]:
                        db.execute("INSERT OR REPLACE INTO settings(key,value) VALUES(?,?)",(key,value))
                assert "RUB" in screen(251,2,"balance_topup")[0]
                incoming.put({"update_id":252,"message":{"message_id":252,"from":{"id":2},"chat":{"id":2,"type":"private"},"text":"120,10"}})
                method,response=outgoing.get(timeout=10)
                assert any(b.get("callback_data")=="fund:12010:cards" for row in response["reply_markup"]["inline_keyboard"] for b in row)
                update(253,2,"fund:12010:cards")
                method,invoice=outgoing.get(timeout=10)
                assert method=="sendInvoice" and invoice["prices"][0]["amount"]==12010
                assert json.loads(invoice["provider_data"])["receipt"]["items"][0]["amount"]["value"]=="120.10"
                for i in [254,255]:
                    incoming.put({"update_id":i,"message":{"message_id":i,"chat":{"id":2,"type":"private"},"from":{"id":2},
                        "successful_payment":{"currency":"RUB","total_amount":12010,"invoice_payload":invoice["payload"],"telegram_payment_charge_id":"local-card"}}})
                    assert "120.10" in outgoing.get(timeout=10)[1]["text"]
                with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                    assert db.execute("SELECT personal_balance FROM users WHERE telegram_id=2").fetchone()==(12010,)
                print("Telegram top-up, card receipt and exactly one credit passed")
            assert "admin_providers" in screen(146,1,"admin_payments")[1]
            assert "admin_provider:stripe" in screen(147,1,"admin_providers")[1]
            assert "admin_provider_edit:stripe:0" in screen(148,1,"admin_provider:stripe")[1]
            screen(149,1,"admin_provider_toggle:stripe")
            with sqlite3.connect(Path(work, "data/vpn_bot.db")) as db:
                assert db.execute("SELECT value FROM settings WHERE key='stripe_enabled'").fetchone() == ("0",)
            assert "admin_refs_mode" in screen(150,1,"admin_refs")[1]
            update(151,1,"admin_backup")
            assert outgoing.get(timeout=30)[0] == "sendDocument"
            assert "отправлена" in outgoing.get(timeout=10)[1]["text"]
            archives = list(Path(work,"data/backups").glob("backup_*.zip"))
            assert len(archives) == 1
            with zipfile.ZipFile(archives[0]) as archive:
                names = archive.namelist()
                assert "vpn_bot.db" in names and "rust-config.json" not in names
                if "QA_XUI_TOKEN_FILE" in os.environ:
                    assert any(x.endswith("_x-ui.db") for x in names), names
                restored = Path(work, "restored.db")
                restored.write_bytes(archive.read("vpn_bot.db"))
            with sqlite3.connect(restored) as saved:
                assert saved.execute("PRAGMA integrity_check").fetchone() == ("ok",)
                assert saved.execute("SELECT count(*) FROM users").fetchone() == (2,)
            print("Backup snapshot extraction and SQLite integrity passed")
            with sqlite3.connect(Path(work, "data/vpn_bot.db")) as db:
                accounts = dict(db.execute("SELECT telegram_id,id FROM users"))
            target = accounts[2]
            protected = accounts[1]
            assert f"admin_remove:{protected}" not in screen(152,1,f"admin_user:{protected}")[1]
            assert "admin_monthly:1:1" in screen(220,1,"admin_groups")[1]
            assert "admin_monthly:1:0" in screen(221,1,"admin_monthly:1:1")[1]
            if "QA_XUI_TOKEN_FILE" in os.environ:
                with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                    clients = db.execute("SELECT panel_email,sub_id FROM vpn_keys WHERE user_id=?", (target,)).fetchall()
                for i, banned in [(222,1),(223,1),(224,0)]:
                    result, actions = screen(i,1,f"admin_ban:{target}:{banned}")
                    assert f"admin_ban:{target}:{1-banned}" in actions and "⚠️" not in result, result
                    for email, sub in clients:
                        with urlopen(Request("http://127.0.0.1:19245/qa/panel/api/clients/get/"+email,
                                             headers={"Authorization":"Bearer "+auth})) as response:
                            obj = json.load(response)["obj"]
                            client = obj.get("client",obj)
                            assert client["subId"] == sub and client["enable"] == (not banned)
                print("Ban, replay and unban verified on all linked panel clients")
                process.terminate()
                process.wait(timeout=15)
                time.sleep(.35)  # Drain the prior long poll before starting a new consumer.
                with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                    db.execute("UPDATE tariffs SET traffic_limit_gb=2 WHERE id=2")
                    db.execute("UPDATE vpn_keys SET traffic_used=100 WHERE id=1")
                    db.execute("UPDATE rust_key_sync SET month=strftime('%Y-%m','now'),reset_stage='pending' WHERE key_id=1")
                process = subprocess.Popen([str(Path(executable).resolve())],cwd=work)
                for _ in range(100):
                    with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                        status = db.execute("""SELECT k.traffic_used,k.traffic_limit,s.reset_stage
                            FROM vpn_keys k JOIN rust_key_sync s ON k.id=s.key_id WHERE k.id=1""").fetchone()
                    if status == (0,2147483648,""):
                        break
                    time.sleep(.1)
                assert status == (0,2147483648,""), status
                print("Pending group quota reset resumed after restart and new panel limit verified")
                def typed(i, content):
                    incoming.put({"update_id":i, "message":{"message_id":i,"from":{"id":1},"chat":{"id":1,"type":"private"},"text":content}})
                    return outgoing.get(timeout=12)[1]
                def confirm(i, view):
                    button = next(b["callback_data"] for row in view["reply_markup"]["inline_keyboard"] for b in row if b.get("callback_data","").startswith("admin_k:confirm:"))
                    assert "применены" in screen(i,1,button)[0]
                def select(i, op):
                    return screen(i,1,f"admin_k:{op}:{target}:1")
                assert f"admin_k:show:{target}:1" in select(240,"card")[1]
                select(241,"custom")
                confirm(243,typed(242,"8 10 4"))
                with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                    email,sub = db.execute("SELECT panel_email,sub_id FROM vpn_keys WHERE id=1").fetchone()
                def panel_key():
                    with urlopen(Request("http://127.0.0.1:19245/qa/panel/api/clients/get/"+email,
                                         headers={"Authorization":"Bearer "+auth})) as response:
                        row=json.load(response).get("obj")
                        return (row.get("client",row) if row else None)
                p = panel_key()
                assert p["subId"]==sub and p["totalGB"]==8*1073741824 and p.get("limitIp",0)==0 and p.get("limitHwid",0)==4
                select(244,"extend")
                confirm(246,typed(245,"2"))
                assert panel_key()["expiryTime"]==p["expiryTime"]+2*86400000
                # Retire only a disposable QA client, and keep the original subscription for renewal.
                process.terminate()
                process.wait(timeout=15)
                time.sleep(.35)
                with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                    db.execute("UPDATE vpn_keys SET expires_at=datetime('now','-2 days') WHERE id=1")
                    db.execute("UPDATE settings SET value='1' WHERE key='expired_key_panel_cleanup_delay_days'")
                old = panel_key()
                old.update(expiryTime=int(time.time()-172800)*1000, enable=False)
                if old.get("uuid"): old["id"]=old["uuid"]
                allowed = "id email security limitIp limitHwid tgId subId comment reset resetDay resetWeekday resetMax group password auth flow secret adTag reverse expiryTime totalGB enable".split()
                old = {k:v for k,v in old.items() if k in allowed}
                with urlopen(Request("http://127.0.0.1:19245/qa/panel/api/clients/update/"+email+"?inboundIds=1",
                          json.dumps(old).encode(), {"Authorization":"Bearer "+auth, "Content-Type":"application/json"})) as response:
                    result = json.load(response)
                    assert result["success"],result.get("msg")
                process = subprocess.Popen([str(Path(executable).resolve())],cwd=work)
                for _ in range(60):
                    if panel_key() is None: break
                    time.sleep(.1)
                assert panel_key() is None
                select(247,"extend")
                confirm(249,typed(248,"5"))
                assert panel_key()["subId"]==sub and panel_key()["enable"]
                print("Admin plan, devices, extension, panel retirement and reactivation with unchanged URL passed")
            prompt = screen(153,1,f"admin_remove:{target}")[1]
            assert any(x.startswith("admin_remove_ok:") for x in prompt)
            screen(154,1,f"admin_user:{target}")
            prompt = screen(155,1,f"admin_remove:{target}")[1]
            confirm = next(x for x in prompt if x.startswith("admin_remove_ok:"))
            result = screen(156,1,confirm)[0]
            assert "Аккаунт удалён" in result, result
            with sqlite3.connect(Path(work, "data/vpn_bot.db")) as db:
                assert db.execute("SELECT telegram_id FROM users").fetchall() == [(1,)]
                assert db.execute("PRAGMA foreign_key_check").fetchall() == []
            print("Admin protection, cancellation and confirmed account removal passed")
            with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                db.execute("UPDATE pages SET text_custom='custom QA' WHERE page_key='main'")
                before=db.execute("SELECT id,telegram_id FROM users").fetchall()
            def prompt_reset(i):
                verify=next(k for k in screen(i,1,"/custom_reset")[1] if k.startswith("admin_reset:verify:"))
                assert "СБРОСИТЬ КАСТОМЫ" in screen(i+1,1,verify)[0]
            prompt_reset(290)
            message(292,1,"no")
            assert "custom QA" in screen(293,1,"/start")[0]
            prompt_reset(294)
            assert "✅" in message(296,1,"СБРОСИТЬ КАСТОМЫ")["text"]
            with sqlite3.connect(Path(work,"data/vpn_bot.db")) as db:
                assert db.execute("SELECT id,telegram_id FROM users").fetchall()==before
                assert not db.execute("SELECT text_custom FROM pages WHERE page_key='main'").fetchone()[0]
            with sqlite3.connect(next(Path(work,"data").glob("custom-reset-*/vpn_bot.db"))) as db:
                assert db.execute("SELECT text_custom FROM pages WHERE page_key='main'").fetchone()==("custom QA",)
            assert "cmd_my_keys" in screen(297,1,"/start")[1]
            print("Confirmed customization reset, rejected phrase, snapshot and user preservation passed")
        finally:
            process.terminate()
            process.wait(timeout=15)


if __name__ == "__main__":
    if sys.argv[1] == "--fixture":
        ThreadingHTTPServer(("127.0.0.1", 19283), Telegram).serve_forever()
    else:
        with ThreadingHTTPServer(("127.0.0.1", 0), Telegram) as fixture:
            threading.Thread(target=fixture.serve_forever, daemon=True).start()
            run(sys.argv[1],fixture)
