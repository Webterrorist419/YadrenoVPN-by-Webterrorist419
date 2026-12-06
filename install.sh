#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
if ! command -v python3 >/dev/null 2>&1; then
    echo 'Установите Python: sudo apt-get install python3 python3-venv' >&2
    exit 1
fi
exec python3 "$SCRIPT_DIR/deploy/manage.py" "$@"
