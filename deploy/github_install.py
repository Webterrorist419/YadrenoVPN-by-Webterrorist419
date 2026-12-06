#!/usr/bin/env python3
"""Download the private source snapshot and open its local installation menu."""
from __future__ import annotations

import getpass
import io
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
import zipfile

REPOSITORY = 'Webterrorist419/YadrenoVPN-by-Webterrorist419'
REF = 'main'
TOKEN_ENV = 'YADRENO_GITHUB_TOKEN'
MAX_DOWNLOAD_BYTES = 64 * 1024 * 1024
MAX_SOURCE_BYTES = 256 * 1024 * 1024
MAX_FILES = 10000
REQUIRED_FILES = ('install.sh', 'deploy/manage.py', 'main.py', 'requirements.txt',
                  'config.py.example', 'database/migrations.py', 'locales/languages.json')


def download_source(token: str) -> bytes:
    request = urllib.request.Request(
        f'https://api.github.com/repos/{REPOSITORY}/zipball/{REF}',
        headers={'Accept': 'application/vnd.github+json',
                 'X-GitHub-Api-Version': '2022-11-28',
                 'User-Agent': 'YadrenoVPN-private-installer'},
    )
    # GitHub redirects the archive to a signed codeload URL. Keep the token
    # on the initial API request instead of forwarding it with the redirect.
    request.add_unredirected_header('Authorization', 'Bearer ' + token)
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            content = response.read(MAX_DOWNLOAD_BYTES + 1)
    except urllib.error.HTTPError as error:
        if error.code in (401, 403, 404):
            raise RuntimeError('Нет доступа к приватному репозиторию. Проверьте токен '
                               'и разрешение Contents: Read-only.') from None
        raise RuntimeError(f'GitHub вернул ошибку HTTP {error.code}.') from None
    except urllib.error.URLError:
        raise RuntimeError('Не удалось подключиться к GitHub. Проверьте соединение.') from None
    if len(content) > MAX_DOWNLOAD_BYTES:
        raise ValueError('Архив исходников превышает допустимый размер.')
    return content


def extract_source(content: bytes, destination: Path) -> Path:
    destination = Path(destination)
    with zipfile.ZipFile(io.BytesIO(content)) as archive:
        entries = archive.infolist()
        if (not entries or len(entries) > MAX_FILES
                or sum(entry.file_size for entry in entries) > MAX_SOURCE_BYTES):
            raise ValueError('Недопустимый размер архива исходников.')
        prefix = None
        seen = set()
        validated = []
        for entry in entries:
            original_name = entry.orig_filename
            path = PurePosixPath(original_name)
            parts = original_name.rstrip('/').split('/')
            mode = stat.S_IFMT(entry.external_attr >> 16)
            if (path.is_absolute() or '\\' in original_name or '\x00' in original_name
                    or any(part in ('', '.', '..') for part in parts)
                    or entry.flag_bits & 1
                    or mode not in (0, stat.S_IFREG, stat.S_IFDIR)):
                raise ValueError('Недопустимый путь или тип файла в архиве.')
            if prefix is None:
                prefix = parts[0]
            if parts[0] != prefix or entry.filename in seen:
                raise ValueError('Неверная структура архива исходников.')
            seen.add(entry.filename)
            relative = parts[1:]
            if not relative:
                if not entry.is_dir():
                    raise ValueError('Неверная структура архива исходников.')
                continue
            validated.append((entry, destination.joinpath(*relative)))
        for entry, target in validated:
            if entry.is_dir():
                target.mkdir(parents=True, exist_ok=True)
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                with archive.open(entry) as source, target.open('xb') as output:
                    shutil.copyfileobj(source, output)
                target.chmod(0o644)
    if any(not (destination / name).is_file() for name in REQUIRED_FILES):
        raise ValueError('В архиве отсутствуют обязательные файлы бота.')
    return destination


def main(argv=None) -> int:
    if sys.platform != 'linux' or os.geteuid() != 0:
        raise RuntimeError('Запускайте установщик на Linux через sudo python3.')
    if sys.version_info < (3, 10):
        raise RuntimeError('Для установщика нужен Python 3.10 или новее.')
    token = os.environ.pop(TOKEN_ENV, '') or getpass.getpass('GitHub token: ')
    if not token.strip():
        raise ValueError('Токен GitHub не введён.')
    print(f'Загружаю приватный репозиторий {REPOSITORY}...', flush=True)
    content = download_source(token.strip())
    del token
    with tempfile.TemporaryDirectory(prefix='yadrenovpn-source-') as folder:
        source = extract_source(content, Path(folder))
        # python3 -c inherits the terminal, so input/getpass in the menu work.
        # TOKEN_ENV was removed before starting any installer subprocess.
        command = ['bash', str(source / 'install.sh'),
                   *(sys.argv[1:] if argv is None else argv)]
        return subprocess.run(command, check=False).returncode


if __name__ == '__main__':
    try:
        raise SystemExit(main())
    except (OSError, RuntimeError, ValueError, zipfile.BadZipFile) as error:
        print(f'Ошибка: {error}', file=sys.stderr)
        raise SystemExit(1)
