"""Development only. Run from the repository with its existing test dependencies installed."""
import asyncio
import json
import logging
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import types
from aiohttp import ClientSession, TCPConnector, web

repo = Path.cwd()
sys.path.insert(0, str(repo))
config = types.ModuleType("config")
exec((repo / "config.py.example").read_text(encoding="utf-8"), config.__dict__)
config.BOT_TOKEN = "123456:ONLY_FOR_LOCAL_COMPATIBILITY_CHECKS"
config.ADMIN_IDS = [1]
config.INSTALLATION_LANGUAGE = "ru"
sys.modules["config"] = config
logging.disable(logging.CRITICAL)
from database import connection, migrations
from core import auth
from web_api.app import create_app
from web_api.settings import WebSettings

host = "127.0.0.1"
origin = "https://localhost"
paths = ["me", "balance", "subscriptions", "payments"]


def port():
    with socket.socket() as sock:
        sock.bind((host, 0))
        return sock.getsockname()[1]


async def baseline():
    connection.DB_PATH = Path(sys.argv[2]) / "data/vpn_bot.db"
    app = create_app(WebSettings(True, int(sys.argv[3]), origin), ui_runtime=Path(sys.argv[2])/"web_runtime")
    runner = web.AppRunner(app, access_log=None)
    await runner.setup()
    await web.TCPSite(runner, host, int(sys.argv[3])).start()
    await asyncio.Event().wait()


def usage(pid):
    d = Path("/proc", str(pid))
    ticks = sum(int(i) for i in (d/"stat").read_text().split()[13:15])
    rss = int((d/"status").read_text().split("VmRSS:")[1].split()[0])
    return ticks/os.sysconf("SC_CLK_TCK"), rss/1024


async def run(which, folder, executable, session, password):
    listen = port()
    base = f"http://{host}:{listen}"
    cfg = {"bot_token": config.BOT_TOKEN, "admin_ids": [1], "language": "ru", "database": "data/vpn_bot.db",
           "web_origin": origin, "web_port": listen, "telegram_api": ["https://api.telegram.org"],
           "telegram_oauth": ["https://oauth.telegram.org"]}
    (folder/"rust-config.json").write_text(json.dumps(cfg))
    if which == "Python":
        cmd = [sys.executable, "-B", str(Path(__file__).resolve()), "--baseline", str(folder), str(listen)]
        proc = subprocess.Popen(cmd, cwd=repo)
    else:
        proc = subprocess.Popen([executable, "--offline"], cwd=folder)
    try:
        async with ClientSession(connector=TCPConnector(limit=16), headers={"Cookie": "__Host-yadreno_session=" + session["token"]}) as client:
            for _ in range(600):
                assert proc.poll() is None
                try:
                    async with client.get(base+"/health") as res:
                        if res.status == 200:
                            break
                except OSError:
                    pass
                await asyncio.sleep(.05)
            async def get(i):
                t = time.monotonic()
                path = paths[i % len(paths)]
                async with client.get(base+"/api/v1/"+path) as res:
                    v = await res.json()
                    assert res.status == 200, (which, path, res.status, v.get("code"))
                return v, 1000*(time.monotonic()-t)
            data = [(await get(i))[0] for i in range(len(paths))]
            async def batch(size):
                return await asyncio.gather(*(get(i) for i in range(size)))
            await batch(64)
            cpu0, _ = usage(proc.pid)
            latencies = []
            start = time.monotonic()
            for _ in range(32):
                latencies.extend(ms for _, ms in await batch(16))
            elapsed = time.monotonic()-start
            cpu1, rss = usage(proc.pid)
            print(which, {"requests": len(latencies), "rps":round(len(latencies)/elapsed,1), "p95_ms": round(sorted(latencies)[int(.95*len(latencies))],2), "cpu_s": round(cpu1-cpu0,2),"rss_MiB":round(rss,1)}, flush=True)
            async with client.post(base+"/api/v1/auth/login",json={"login":"existing","password":password},
                                   headers={"Origin":origin,"X-CSRF-Token":session["csrf"]}) as res:
                assert res.status == 200 and (await res.json())["account_id"] == session["account_id"]
            return data
    finally:
        proc.terminate()
        proc.wait(timeout=20)


async def compare():
    executable = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        connection.DB_PATH = root/"legacy.sqlite"
        migrations.run_migrations()
        password = os.urandom(18).hex()
        session = await auth.register(login="existing",password=password,confirm_password=password,accept_terms=True,ip=host)
        with connection.get_db() as db:
            db.execute("INSERT INTO tariffs(name,duration_days,group_id,price_minor,max_ips) VALUES('QA',30,1,100,2)")
            db.execute("INSERT INTO vpn_keys(user_id,tariff_id,custom_name,expires_at) VALUES(?,2,'Existing',datetime('now','+30 days'))",(session["account_id"],))
            db.execute("UPDATE pages SET text_custom='Existing layout' WHERE page_key='main'")
            db.execute("INSERT INTO payments(user_id,tariff_id,vpn_key_id,order_id,payment_type,purpose,fulfillment_status) VALUES(?,2,1,'00Q','trial','trial','completed')",(session["account_id"],))
        results = []
        for i, which in enumerate(["Python", "Rust", "Rust", "Python"]):
            env = root/str(i)
            (env/"data").mkdir(parents=True)
            with sqlite3.connect(connection.DB_PATH) as c, sqlite3.connect(env/"data/vpn_bot.db") as dest:
                c.backup(dest)
            results.append(await run(which,env,executable,session,password))
            with sqlite3.connect(env/"data/vpn_bot.db") as c:
                assert c.execute("SELECT text_custom FROM pages WHERE page_key='main'").fetchone()[0]=="Existing layout"
                assert not c.execute("PRAGMA foreign_key_check").fetchall()
        for i, path in enumerate(paths):
            assert all(x[i] == results[0][i] for x in results), "mismatch in " + path
        print("Matched response bodies and accepted legacy Argon2id password and session")


if __name__ == "__main__":
    asyncio.run(baseline() if sys.argv[1]=="--baseline" else compare())
