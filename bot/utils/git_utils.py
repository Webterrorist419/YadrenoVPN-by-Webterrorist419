"""Read-only local Git identity. Code updates belong to deploy/manage.py."""
from pathlib import Path
import subprocess


def run_git_command(args, timeout=30):
    if not isinstance(args, list) or not args or args[0] not in {'log', 'rev-parse', 'show'}:
        return False, 'Изменение кода через бот отключено'
    try:
        result = subprocess.run(['git', *args], cwd=Path(__file__).resolve().parents[2],
                                capture_output=True, text=True, encoding='utf-8', timeout=timeout)
        return result.returncode == 0, (result.stdout + result.stderr).strip()
    except (OSError, subprocess.SubprocessError):
        return False, 'Локальная информация Git недоступна'
