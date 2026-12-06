#!/usr/bin/env bash
set -euo pipefail

ROOT_COMMAND=()
if (( EUID != 0 )); then
    if ! command -v sudo >/dev/null 2>&1; then
        echo 'Запустите установщик от root или установите sudo.' >&2
        exit 1
    fi
    ROOT_COMMAND=(sudo)
fi

if ! command -v python3 >/dev/null 2>&1; then
    "${ROOT_COMMAND[@]}" apt-get update
    "${ROOT_COMMAND[@]}" apt-get install -y python3 ca-certificates
fi

SCRIPT_PATH="${BASH_SOURCE[0]:-}"
if [[ -n "$SCRIPT_PATH" && -f "$SCRIPT_PATH" ]]; then
    SCRIPT_DIR="$(cd -- "$(dirname -- "$SCRIPT_PATH")" && pwd -P)"
    if [[ -f "$SCRIPT_DIR/deploy/manage.py" ]]; then
        exec "${ROOT_COMMAND[@]}" python3 "$SCRIPT_DIR/deploy/manage.py" "$@"
    fi
fi

# When started through curl/process substitution, fetch the public bootstrap.
exec "${ROOT_COMMAND[@]}" python3 -c '
import urllib.request
url = "https://raw.githubusercontent.com/Webterrorist419/YadrenoVPN-by-Webterrorist419/main/deploy/github_install.py"
with urllib.request.urlopen(url, timeout=60) as response:
    code = response.read()
exec(compile(code, "github_install.py", "exec"))
' "$@"
