"""Verify bidirectional publication compatibility using only temporary keys and databases."""
import json
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile
import time
from urllib.request import Request, urlopen
from urllib.error import HTTPError

root = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(root))
from web_tools.distribution import install_base
from web_tools.publication import activate
from web_tools.package import verify_package


def request(url):
    with urlopen(url, timeout=5) as response:
        return response.read(), response.headers


def check(binary, old):
    with tempfile.TemporaryDirectory() as temp:
        workspace = Path(temp)
        runtime = workspace / "web_runtime"
        runtime.mkdir()
        if old:
            candidate = install_base(root, runtime)
            bundle = (Path(candidate["stage"]) / "package.zip").read_bytes()
            activate(runtime, bundle, json.loads((runtime / "identity.json").read_bytes()))
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        config = {"language": "ru", "admin_ids": [1], "bot_token": "123456:" + secrets.token_urlsafe(),
                  "telegram_api": ["https://api.telegram.org"], "telegram_oauth": ["https://oauth.telegram.org"],
                  "web_origin": "https://localhost", "web_port": port, "database": "data/vpn_bot.db"}
        (workspace / "rust-config.json").write_text(json.dumps(config))
        origin = f"http://127.0.0.1:{port}"
        process = subprocess.Popen([binary, "--offline"], cwd=workspace)
        try:
            for _ in range(120):
                assert process.poll() is None
                try:
                    request(origin + "/health")
                    break
                except OSError:
                    time.sleep(.1)
            manifest_url = origin + "/api/v1/ui/manifest"
            data, headers = request(manifest_url)
            manifest = json.loads(data)["manifest"]
            try:
                request(Request(manifest_url, headers={"If-None-Match": headers["ETag"]}))
            except HTTPError as response:
                assert response.code == 304
            else:
                raise AssertionError("missing conditional response")
            content, _ = request(origin + "/api/v1/ui/packages/" + manifest["content_hash"])
            signed, assets = verify_package(content, json.loads((runtime / "identity.json").read_bytes()))
            assert signed["manifest"] == manifest
            if old:
                assert content == bundle
            for name, body in assets.items():
                assert request(origin + "/ui/versions/" + manifest["build_id"] + "/" + name)[0] == body
            assert request(origin + "/orders/abc")[0] == request(origin + "/")[0]
            assert "/api/v1/orders/{id}/method" in json.loads(request(origin + "/api/v1/openapi.json")[0])["paths"]
        finally:
            process.terminate()
            process.wait(timeout=10)
        if old:
            path = runtime / "publications" / manifest["build_id"] / "manifest.json"
            data = json.loads(path.read_bytes())
            data["manifest"]["product_version"] = "modified"
            path.write_text(json.dumps(data))
            result = subprocess.run([binary, "--check"], cwd=workspace, capture_output=True, timeout=10)
            assert result.returncode != 0
        print("Publication", "Python -> Rust" if old else "Rust -> Python", "verified", len(assets), "assets")


if __name__ == "__main__":
    for old in [False, True]:
        check(str(Path(sys.argv[1]).resolve()), old)
