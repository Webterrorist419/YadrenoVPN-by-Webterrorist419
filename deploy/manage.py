#!/usr/bin/env python3
"""Local-only multi-instance manager for Ubuntu/Debian with systemd."""
from __future__ import annotations

import argparse
import ast
from contextlib import closing
import getpass
import json
import os
from pathlib import Path
import re
import shutil
import socket
import sqlite3
import stat
import subprocess
import sys
import time
import urllib.request
import uuid

ROOT = Path('/opt/yadrenovpn')
UNITS = Path('/etc/systemd/system')
NGINX = Path('/etc/nginx/conf.d')
CERTS = Path('/etc/yadrenovpn')
SOURCE = Path(__file__).resolve().parents[1]
MUTABLE = ('logs', 'backup', 'custom_extensions', 'custom_web', 'web_runtime')
EXCLUDE = {'.git', '.venv', 'venv', 'env', 'node_modules', '__pycache__', '.pytest_cache',
           'config.py', 'vpn_bot.db', 'vpn_bot.db-wal', 'vpn_bot.db-shm', 'checks', 'tests',
           '.env', '.evn', *MUTABLE}


def system_command(command):
    """Find system tools even when sudo inherited a PATH without sbin."""
    return shutil.which(command) or shutil.which(command, path=os.pathsep.join((
        '/usr/local/sbin', '/usr/local/bin', '/usr/sbin', '/usr/bin', '/sbin', '/bin',
    )))


def run(args, *, check=True, capture=False, cwd=None):
    command = list(map(str, args))
    command[0] = system_command(command[0]) or command[0]
    return subprocess.run(command, check=check, cwd=cwd, text=True,
                          stdout=subprocess.PIPE if capture else None,
                          stderr=subprocess.PIPE if capture else None)


def name(value):
    if not isinstance(value, str) or not re.fullmatch(r'[a-z][a-z0-9-]{0,23}', value):
        raise ValueError('Имя: 1–24 латинских символа, цифры и дефис; начало — буква.')
    return value


def domain(value):
    value = value.rstrip('.').encode('idna').decode('ascii').lower()
    if len(value) > 253 or '.' not in value or not all(re.fullmatch(r'[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?', item) for item in value.split('.')):
        raise ValueError('Нужен домен без https://, порта, пути и пробелов.')
    import ipaddress
    try:
        ipaddress.ip_address(value)
    except ValueError:
        return value
    raise ValueError('Нужен домен, а не IP-адрес.')


def no_links(path):
    path = Path(path).absolute()
    if any(item.is_symlink() for item in (path, *path.parents)):
        raise ValueError('Символические ссылки в управляемых путях запрещены: ' + str(path))
    return path


def write(path, content, mode=0o600):
    path = no_links(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name('.' + path.name + '.' + uuid.uuid4().hex)
    try:
        with temporary.open('x', encoding='utf-8', newline='\n') as stream:
            stream.write(content)
        temporary.chmod(mode)
        os.replace(temporary, path)
    finally:
        temporary.unlink(missing_ok=True)


def copy_tree(source, destination, *, exclude=(), private=False):
    """Never read a symlink, socket or device while copying as root."""
    source, destination = no_links(source), no_links(destination)
    destination.mkdir(parents=True, exist_ok=False)
    destination.chmod(0o700 if private else 0o755)
    for folder, directories, files in os.walk(source, followlinks=False):
        directories[:] = [item for item in directories if item not in exclude]
        target = destination / Path(folder).relative_to(source)
        target.mkdir(exist_ok=True)
        target.chmod(0o700 if private else 0o755)
        for item in directories + files:
            if item in exclude or item.endswith(('.pyc', '.db-wal', '.db-shm')):
                continue
            original = Path(folder) / item
            mode = original.lstat().st_mode
            if not (stat.S_ISDIR(mode) or stat.S_ISREG(mode)):
                raise ValueError('Недопустимый тип файла: ' + str(original))
            if stat.S_ISREG(mode):
                shutil.copyfile(original, target / item)
                (target / item).chmod(stat.S_IMODE(mode) & 0o700 if private else 0o644)


def source_path(value):
    folder = no_links(Path(value).absolute())
    for required in ('main.py', 'requirements.txt', 'config.py.example', 'database/migrations.py', 'locales/languages.json'):
        if not (folder / required).is_file():
            raise ValueError('Неполная папка исходников: ' + required)
    return folder


def user_name(instance):
    return 'yadreno-' + name(instance)


def service(instance):
    return 'yadrenovpn-' + name(instance) + '.service'


def instance_path(instance):
    return no_links(ROOT / name(instance))


def metadata(instance):
    value = json.loads(no_links(instance_path(instance) / 'instance.json').read_text(encoding='utf-8'))
    if value.get('name') != instance:
        raise ValueError('Неверные метаданные экземпляра')
    if type(value.get('port')) is not int or not 1024 <= value['port'] <= 65535:
        raise ValueError('Неверный порт экземпляра')
    return value


def save_metadata(instance, value):
    write(instance_path(instance) / 'instance.json', json.dumps(value, ensure_ascii=False, indent=2))


def installed():
    if not ROOT.exists():
        return []
    no_links(ROOT)
    return sorted(item.name for item in ROOT.iterdir() if item.is_dir() and not item.is_symlink() and (item / 'instance.json').is_file())


def as_user(instance, arguments, *, app=None, database=None, venv=None, capture=False):
    folder = instance_path(instance)
    return run(['runuser', '-u', user_name(instance), '--', 'env', 'PYTHONDONTWRITEBYTECODE=1',
                'YADRENO_DATABASE_PATH=' + str(database or folder / 'data/vpn_bot.db'),
                (venv or folder / 'venv') / 'bin/python', *arguments], cwd=app or folder / 'app', capture=capture)


def own(path, instance, *, recursive=False):
    import pwd
    account = pwd.getpwnam(user_name(instance))
    os.chown(no_links(path), account.pw_uid, account.pw_gid)
    if recursive:
        for folder, directories, files in os.walk(path, followlinks=False):
            for entry in directories + files:
                child = no_links(Path(folder) / entry)
                if not (child.is_file() or child.is_dir()):
                    raise ValueError('Неверный тип файла')
                os.chown(child, account.pw_uid, account.pw_gid)


def set_instance_access(instance):
    """Keep code readable by its service even when root uses umask 077."""
    import pwd
    folder = instance_path(instance)
    no_links(ROOT).chmod(0o711)
    folder.chmod(0o750)
    os.chown(folder, 0, pwd.getpwnam(user_name(instance)).pw_gid)
    app = no_links(folder / 'app')
    if app.is_dir():
        for current, directories, _files in os.walk(app, followlinks=False):
            directories[:] = [item for item in directories if item not in MUTABLE]
            no_links(current).chmod(0o755)


def ensure_venv_support():
    # Match Debian/Ubuntu's python3-venv package instead of a custom Python
    # which may appear earlier in root's PATH.
    system = Path('/usr/bin/python3')
    python = str(system) if system.is_file() else shutil.which('python3')
    if not python:
        raise ValueError('Не найден системный Python 3. Сначала выполните пункт «Зависимости».')
    command = [python, '-c', 'import venv, ensurepip']
    probe = run(command, cwd='/', capture=True, check=False)
    if probe.returncode == 0:
        return python
    if not shutil.which('apt-get'):
        raise ValueError('Для системного Python не установлен модуль venv/ensurepip. Нужен пакет python3-venv.')
    print('Устанавливаю поддержку Python venv/ensurepip...')
    run(['apt-get', 'update'], cwd='/')
    run(['apt-get', 'install', '-y', 'python3-venv', 'python3-pip'], cwd='/')
    if run(command, cwd='/', capture=True, check=False).returncode != 0:
        raise RuntimeError('Модуль ensurepip по-прежнему недоступен для ' + python + '. Проверьте вывод APT выше.')
    return python


def prepare_venv(instance, folder, app, *, python=None):
    python = python or ensure_venv_support()
    folder.mkdir()
    own(folder, instance)
    try:
        run(['runuser', '-u', user_name(instance), '--', python, '-m', 'venv', folder], cwd='/')
    except subprocess.CalledProcessError as error:
        raise RuntimeError('Не удалось создать Python-окружение. Настройки сохранены. '
                           'Для продолжения: bash install.sh resume-install ' + instance) from error
    as_user(instance, ['-m', 'pip', 'install', '--disable-pip-version-check', '--no-cache-dir',
                      '-r', app / 'requirements.txt'], app=app, venv=folder)
    # Standard venv executable links must not be followed during chown.
    for parent, directories, files in os.walk(folder, followlinks=False):
        os.chown(parent, 0, 0)
        os.chmod(parent, 0o755)
        for entry in files:
            path = Path(parent) / entry
            info = path.lstat()
            os.chown(path, 0, 0, follow_symlinks=False)
            if stat.S_ISREG(info.st_mode):
                path.chmod(0o755 if info.st_mode & 0o111 else 0o644)


def config_values(path):
    values = {}
    for node in ast.parse(path.read_text(encoding='utf-8')).body:
        if isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name):
            if node.targets[0].id in {'BOT_TOKEN', 'ADMIN_IDS', 'INSTALLATION_LANGUAGE'}:
                values[node.targets[0].id] = ast.literal_eval(node.value)
    return values


def config_text(source, language, admins, token):
    # Keep every shipped runtime default, including required panel retry settings.
    return ((Path(source) / 'config.py.example').read_text(encoding='utf-8') +
            '\n# Local instance configuration\n' + f'BOT_TOKEN = {token!r}\nADMIN_IDS = {admins!r}\n'
            f'INSTALLATION_LANGUAGE = {language!r}\n')


def free_port():
    assigned = {metadata(item)['port'] for item in installed()}
    for port in range(19000, 29000):
        if port in assigned:
            continue
        try:
            with socket.socket() as listener, socket.socket() as webhook:
                listener.bind(('127.0.0.1', port))
                webhook.bind(('127.0.0.1', port + 10000))
                return port
        except OSError:
            continue
    raise ValueError('Нет свободного веб-порта')


def unit_text(instance, port=19000):
    folder = instance_path(instance)
    writable = [folder / 'data', *(folder / 'app' / item for item in MUTABLE)]
    return f'''# Managed by YadrenoVPN local manager: {instance}
[Unit]
Description=YadrenoVPN ({instance})
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=60
StartLimitBurst=5

[Service]
Type=simple
User={user_name(instance)}
Group={user_name(instance)}
WorkingDirectory={folder}/app
Environment=PYTHONUNBUFFERED=1 PYTHONDONTWRITEBYTECODE=1
Environment=YADRENO_DATABASE_PATH={folder}/data/vpn_bot.db
Environment=YADRENO_READY_FILE={folder}/data/runtime-ready
Environment=YADRENO_WEBHOOK_PORT={port + 10000}
ExecStart={folder}/venv/bin/python {folder}/app/main.py
Restart=on-failure
RestartSec=5
TimeoutStopSec=45
KillMode=control-group
UMask=0077
NoNewPrivileges=true
PrivateTmp=true
ProtectHome=true
ProtectSystem=strict
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictSUIDSGID=true
CapabilityBoundingSet=
ReadWritePaths={' '.join(map(str, writable))}

[Install]
WantedBy=multi-user.target
'''


def start(instance, *, timeout=40):
    marker = instance_path(instance) / 'data/runtime-ready'
    marker.unlink(missing_ok=True)
    run(['systemctl', 'reset-failed', service(instance)], check=False)
    run(['systemctl', 'restart', service(instance)])
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        active = run(['systemctl', 'is-active', '--quiet', service(instance)], check=False).returncode == 0
        if active and marker.is_file():
            return
        time.sleep(1)
    raise RuntimeError('Запуск не завершён. Посмотрите журнал: bash install.sh logs ' + instance)


def stop(instance):
    run(['systemctl', 'stop', service(instance)])


def migrate(instance, app=None, database=None, venv=None):
    as_user(instance, ['-c', 'from database.migrations import run_migrations; run_migrations(snapshot=False)'],
            app=app, database=database, venv=venv)


def setup_mutable(instance, app):
    for item in MUTABLE:
        target = app / item
        target.mkdir(exist_ok=True, mode=0o700)
        own(target, instance, recursive=True)


def install(instance, language, admins, token, source):
    instance, source = name(instance), source_path(source)
    languages = json.loads((source / 'locales/languages.json').read_text(encoding='utf-8'))
    if language not in languages:
        raise ValueError('Неизвестный язык: ' + language)
    if not re.fullmatch(r'[0-9]{5,20}:[A-Za-z0-9_-]{20,100}', token):
        raise ValueError('Неверный формат токена Telegram')
    if not admins or any(type(item) is not int or item <= 0 for item in admins):
        raise ValueError('Нужен положительный Telegram ID администратора')
    token_id = token.split(':', 1)[0]
    if any(metadata(item).get('bot_id') == token_id for item in installed()):
        raise ValueError('Для каждого экземпляра нужен отдельный бот BotFather.')
    folder, port = instance_path(instance), free_port()
    if folder.exists():
        raise ValueError('Каталог экземпляра уже существует: ' + str(folder))
    import pwd
    try:
        pwd.getpwnam(user_name(instance))
    except KeyError:
        pass
    else:
        raise ValueError('Системный пользователь уже существует: ' + user_name(instance))
    python = ensure_venv_support()
    run(['useradd', '--system', '--user-group', '--home-dir', '/nonexistent', '--shell', '/usr/sbin/nologin', user_name(instance)])
    folder.mkdir(mode=0o750)
    account = pwd.getpwnam(user_name(instance))
    os.chown(folder, 0, account.pw_gid)
    save_metadata(instance, {'name': instance, 'language': language, 'port': port, 'bot_id': token_id,
                             'web': None, 'install_status': 'installing'})
    (folder / 'data').mkdir(mode=0o700)
    own(folder / 'data', instance)
    copy_tree(source, folder / 'app', exclude=EXCLUDE)
    config = config_text(source, language, admins, token)
    write(folder / 'app/config.py', config, 0o640)
    os.chown(folder / 'app/config.py', 0, account.pw_gid)
    set_instance_access(instance)
    setup_mutable(instance, folder / 'app')
    prepare_venv(instance, folder / 'venv', folder / 'app', python=python)
    migrate(instance)
    owned_file(UNITS / service(instance), instance)
    write(UNITS / service(instance), unit_text(instance, port), 0o644)
    run(['systemctl', 'daemon-reload'])
    run(['systemctl', 'enable', service(instance)])
    start(instance)
    save_metadata(instance, {**metadata(instance), 'install_status': 'ready'})
    print('Установлен экземпляр:', instance, 'язык:', language)


def resume_install(instance):
    """Finish a first installation interrupted before database creation."""
    folder, meta = instance_path(instance), metadata(instance)
    database = no_links(folder / 'data/vpn_bot.db')
    if database.exists() or meta.get('install_status') == 'ready':
        raise ValueError('База экземпляра уже существует. Используйте управление или обновление; '
                         'продолжение первичной установки не изменяет существующие базы.')
    unit = owned_file(UNITS / service(instance), instance)
    if run(['systemctl', 'is-active', '--quiet', service(instance)], check=False).returncode == 0:
        raise ValueError('Экземпляр уже работает; продолжение установки отменено')
    app = source_path(folder / 'app')
    values = config_values(no_links(app / 'config.py'))
    if (str(values.get('BOT_TOKEN', '')).partition(':')[0] != meta.get('bot_id')
            or not values.get('ADMIN_IDS') or values.get('INSTALLATION_LANGUAGE') != meta.get('language')):
        raise ValueError('Сохранённые настройки не соответствуют экземпляру')
    set_instance_access(instance)
    python = ensure_venv_support()
    venv = no_links(folder / 'venv')
    if venv.exists():
        if not venv.is_dir():
            raise ValueError('Путь виртуального окружения не является каталогом')
        # Retain the failed environment; do not delete data while repairing.
        os.replace(venv, folder / ('venv-incomplete-' + uuid.uuid4().hex[:8]))
    prepare_venv(instance, venv, app, python=python)
    migrate(instance)
    write(unit, unit_text(instance, meta['port']), 0o644)
    run(['systemctl', 'daemon-reload'])
    run(['systemctl', 'enable', service(instance)])
    start(instance)
    save_metadata(instance, {**meta, 'install_status': 'ready'})
    print('Установка продолжена и завершена:', instance)


def database_copy(source, destination):
    source, destination = no_links(source), no_links(destination)
    with closing(sqlite3.connect(source)) as source_db, closing(sqlite3.connect(destination)) as target:
        source_db.backup(target)
        if target.execute('PRAGMA quick_check').fetchone()[0] != 'ok':
            raise ValueError('Резервная копия базы не прошла проверку')


def restore_database(folder, source):
    for suffix in ('-wal', '-shm'):
        no_links(folder / ('data/vpn_bot.db' + suffix)).unlink(missing_ok=True)
    target, temporary = folder / 'data/vpn_bot.db', folder / 'data/restore.sqlite'
    no_links(temporary).unlink(missing_ok=True)
    database_copy(source, temporary)
    temporary.chmod(0o600)
    own(temporary, folder.name)
    os.replace(temporary, no_links(target))


def update(instance, source):
    folder, source = instance_path(instance), source_path(source)
    metadata(instance)
    if source.is_relative_to(folder):
        raise ValueError('Нужна отдельная локальная папка исходников.')
    if (folder / 'transaction.json').exists():
        raise ValueError('Есть незавершённое обновление. Выполните recover ' + instance)
    stamp = time.strftime('%Y%m%d-%H%M%S') + '-' + uuid.uuid4().hex[:8]
    candidate, new_venv = folder / ('candidate-' + stamp), folder / ('venv-' + stamp)
    copy_tree(source, candidate, exclude=EXCLUDE)
    shutil.copyfile(no_links(folder / 'app/config.py'), candidate / 'config.py')
    candidate.joinpath('config.py').chmod(0o640)
    import pwd
    os.chown(candidate / 'config.py', 0, pwd.getpwnam(user_name(instance)).pw_gid)
    prepare_venv(instance, new_venv, candidate)
    stop(instance)
    snapshot = folder / 'snapshots' / stamp
    snapshot.mkdir(parents=True, mode=0o700)
    try:
        database_copy(folder / 'data/vpn_bot.db', snapshot / 'database.sqlite')
        for item in MUTABLE:
            if (folder / 'app' / item).exists():
                copy_tree(folder / 'app' / item, candidate / item, private=True)
        setup_mutable(instance, candidate)
        candidate_db = folder / 'data/candidate.sqlite'
        no_links(candidate_db).unlink(missing_ok=True)
        database_copy(snapshot / 'database.sqlite', candidate_db)
        own(candidate_db, instance)
        migrate(instance, candidate, candidate_db, new_venv)
        write(folder / 'transaction.json', json.dumps({'snapshot': stamp}))
        os.replace(folder / 'app', snapshot / 'app')
        os.replace(folder / 'venv', snapshot / 'venv')
        os.replace(candidate, folder / 'app')
        os.replace(new_venv, folder / 'venv')
        restore_database(folder, candidate_db)
        start(instance)
    except BaseException:
        if (folder / 'transaction.json').exists():
            recover(instance)
        else:
            start(instance)
        raise
    (folder / 'transaction.json').unlink(missing_ok=True)
    print('Обновлено из локальных файлов:', instance, '\nКопия для отката:', stamp)


def recover(instance, snapshot_id=None):
    folder, journal = instance_path(instance), instance_path(instance) / 'transaction.json'
    manual = snapshot_id is not None
    if snapshot_id is None:
        snapshot_id = json.loads(no_links(journal).read_text(encoding='utf-8'))['snapshot']
    if not re.fullmatch(r'[0-9]{8}-[0-9]{6}-[a-f0-9]{8}', snapshot_id):
        raise ValueError('Неверное имя резервной копии')
    snapshot = no_links(folder / 'snapshots' / snapshot_id)
    if not snapshot.is_dir() or not (snapshot / 'database.sqlite').is_file():
        raise ValueError('Резервная копия не найдена')
    if manual and not all((snapshot / item).is_dir() for item in ('app', 'venv')):
        raise ValueError('Эта точка отката уже использована или неполна')
    stop(instance)
    for item in ('app', 'venv'):
        saved, current = no_links(snapshot / item), no_links(folder / item)
        if saved.exists():
            if current.exists():
                os.replace(current, folder / (item + '-rejected-' + uuid.uuid4().hex[:8]))
            os.replace(saved, current)
    restore_database(folder, snapshot / 'database.sqlite')
    journal.unlink(missing_ok=True)
    start(instance)
    print('Восстановлен экземпляр:', instance)


def restore_db(instance, source):
    folder, source = instance_path(instance), no_links(Path(source).absolute())
    if not source.is_file():
        raise ValueError('Файл SQLite не найден')
    with closing(sqlite3.connect(source.as_uri() + '?mode=ro', uri=True)) as conn:
        if conn.execute('PRAGMA integrity_check').fetchall() != [('ok',)]:
            raise ValueError('База повреждена')
        if conn.execute('PRAGMA foreign_key_check').fetchone():
            raise ValueError('Нарушена целостность базы')
        version = conn.execute('SELECT version FROM schema_version').fetchone()
        declared = ast.parse(no_links(folder / 'app/database/migrations.py').read_text(encoding='utf-8'))
        limits = {target.id: ast.literal_eval(node.value) for node in declared.body if isinstance(node, ast.Assign)
                  for target in node.targets if isinstance(target, ast.Name) and target.id in {'INITIAL_VERSION', 'LATEST_VERSION'}}
        if not version or not limits['INITIAL_VERSION'] <= version[0] <= limits['LATEST_VERSION']:
            raise ValueError('Неподдерживаемая версия базы')
    web_settings = settings(instance)
    stop(instance)
    before = folder / 'data' / ('before-restore-' + uuid.uuid4().hex + '.sqlite')
    try:
        database_copy(folder / 'data/vpn_bot.db', before)
        before.chmod(0o600)
        candidate = folder / 'data/restore-candidate.sqlite'
        no_links(candidate).unlink(missing_ok=True)
        database_copy(source, candidate)
        own(candidate, instance)
        migrate(instance, database=candidate)
        restore_database(folder, candidate)
        settings(instance, web_settings)
        start(instance)
    except BaseException:
        stop(instance)
        if before.is_file():
            restore_database(folder, before)
        start(instance)
        raise
    print('База восстановлена. Предыдущее состояние:', before)


def owned_file(path, instance):
    path = no_links(path)
    if path.exists() and not path.read_text(encoding='utf-8').startswith('# Managed by YadrenoVPN local manager: ' + instance + '\n'):
        raise ValueError('Отказ изменять чужой файл: ' + str(path))
    return path


def nginx_text(instance, host, port, cert=None, key=None):
    header = '# Managed by YadrenoVPN local manager: ' + instance + '\n'
    challenge = f'location ^~ /.well-known/acme-challenge/ {{ root {ROOT}/{instance}/acme; }}'
    if cert is None:
        return header + f'server {{ listen 80; server_name {host}; {challenge} location / {{ return 404; }} }}\n'
    return header + f'''server {{
    listen 80;
    server_name {host};
    {challenge}
    location / {{ return 308 https://{host}$request_uri; }}
}}
server {{
    listen 443 ssl;
    server_name {host};
    ssl_certificate {cert};
    ssl_certificate_key {key};
    ssl_protocols TLSv1.2 TLSv1.3;
    client_max_body_size 64k;
    add_header X-Content-Type-Options nosniff always;
    location / {{
        proxy_pass http://127.0.0.1:{port};
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-Proto https;
        proxy_set_header X-Forwarded-For "";
        proxy_set_header Forwarded "";
        proxy_buffering off;
        proxy_read_timeout 90s;
    }}
}}
'''


def validate_certificate(host, certificate, key):
    certificate, key = Path(certificate).absolute(), Path(key).absolute()
    if not certificate.is_file() or not key.is_file():
        raise ValueError('Сертификат или приватный ключ не найден')
    run(['openssl', 'x509', '-in', certificate, '-noout', '-checkend', '0'], capture=True)
    run(['openssl', 'x509', '-in', certificate, '-noout', '-checkhost', host], capture=True)
    public_cert = run(['openssl', 'x509', '-in', certificate, '-pubkey', '-noout'], capture=True).stdout
    public_key = run(['openssl', 'pkey', '-in', key, '-passin', 'pass:', '-pubout'], capture=True).stdout
    if public_cert != public_key:
        raise ValueError('Приватный ключ не соответствует сертификату')
    return certificate, key


def settings(instance, values=None):
    keys = ('web_enabled', 'web_public_origin', 'web_listen_port', 'web_listen_host', 'web_trusted_proxies')
    with closing(sqlite3.connect(no_links(instance_path(instance) / 'data/vpn_bot.db'), timeout=30)) as conn, conn:
        if values is None:
            return {key: (row[0] if (row := conn.execute('SELECT value FROM settings WHERE key=?', (key,)).fetchone()) else None) for key in keys}
        if set(values) != set(keys):
            raise ValueError('Неполный набор веб-настроек')
        for key, value in values.items():
            if value is None:
                conn.execute('DELETE FROM settings WHERE key=?', (key,))
            else:
                conn.execute('INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value', (key, value))


def telegram_menu(instance, url=None):
    token = config_values(instance_path(instance) / 'app/config.py')['BOT_TOKEN']
    menu = {'type': 'web_app', 'text': '🌐', 'web_app': {'url': url}} if url else {'type': 'default'}
    request = urllib.request.Request('https://api.telegram.org/bot' + token + '/setChatMenuButton',
        data=json.dumps({'menu_button': menu}).encode(), headers={'Content-Type': 'application/json'})
    try:
        with urllib.request.urlopen(request, timeout=15) as response:
            if not json.load(response).get('ok'):
                raise ValueError('Telegram rejected menu')
    except Exception:
        # urllib exceptions may contain the token-bearing URL: never print them.
        print('Не удалось изменить кнопку меню Telegram. Проверьте её в BotFather; сайт настроен.')


def ensure_web_dependencies(*, letsencrypt=False):
    required = ['nginx', 'openssl'] + (['certbot'] if letsencrypt else [])
    missing = [command for command in required if not system_command(command)]
    if not missing:
        return
    if not system_command('apt-get'):
        raise ValueError('Не найдены системные зависимости сайта: ' + ', '.join(missing)
                         + '. Установите их и повторите настройку домена.')
    print('Устанавливаю системные зависимости сайта: ' + ', '.join(missing))
    run(['apt-get', 'update'], cwd='/')
    run(['apt-get', 'install', '-y', *missing], cwd='/')
    missing = [command for command in required if not system_command(command)]
    if missing:
        raise RuntimeError('После установки не найдены: ' + ', '.join(missing))


def web_setup(instance, host, *, certificate=None, key=None, email=None, external=False):
    meta, folder, host = metadata(instance), instance_path(instance), domain(host)
    for other in installed():
        if other != instance and (metadata(other).get('web') or {}).get('domain') == host:
            raise ValueError('Домен уже используется экземпляром ' + other)
    if sum((bool(certificate or key), bool(email), bool(external))) != 1:
        raise ValueError('Выберите один режим: --cert/--key, --email или --external.')
    if certificate or key:
        if not certificate or not key:
            raise ValueError('Нужны оба параметра: --cert и --key')
    if email and not re.fullmatch(r'[^\s@]+@[^\s@]+\.[^\s@]+', email):
        raise ValueError('Некорректный email')
    nginx_file = owned_file(NGINX / ('yadrenovpn-' + instance + '.conf'), instance)
    old_nginx = nginx_file.read_text() if nginx_file.exists() else None
    if not external:
        ensure_web_dependencies(letsencrypt=bool(email))
        run(['nginx', '-t'])
    if certificate:
        certificate, key = validate_certificate(host, certificate, key)
    old_settings = settings(instance)
    ssl_dir, saved_certs = no_links(CERTS / instance), None
    if certificate:
        ssl_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        saved_certs = {item: no_links(ssl_dir / item).read_text() if (ssl_dir / item).exists() else None for item in ('fullchain.pem', 'privkey.pem')}
    stop(instance)
    try:
        if not external:
            if certificate:
                write(ssl_dir / 'fullchain.pem', certificate.read_text(), 0o600)
                write(ssl_dir / 'privkey.pem', key.read_text(), 0o600)
                cert_path, key_path, mode = ssl_dir / 'fullchain.pem', ssl_dir / 'privkey.pem', 'custom'
            else:
                acme = folder / 'acme'
                acme.mkdir(exist_ok=True, mode=0o755)
                acme.chmod(0o755)
                folder.chmod(0o751)
                write(nginx_file, nginx_text(instance, host, meta['port']), 0o644)
                run(['nginx', '-t'])
                run(['systemctl', 'reload-or-restart', 'nginx'])
                write(Path('/etc/letsencrypt/renewal-hooks/deploy/yadrenovpn'),
                      '#!/bin/sh\n/usr/sbin/nginx -t && /usr/bin/systemctl reload nginx\n', 0o755)
                run(['certbot', 'certonly', '--webroot', '-w', acme, '--cert-name', 'yadreno-' + instance,
                     '-d', host, '--email', email, '--agree-tos', '--non-interactive', '--force-renewal'])
                cert_path = Path('/etc/letsencrypt/live') / ('yadreno-' + instance) / 'fullchain.pem'
                key_path = cert_path.with_name('privkey.pem')
                validate_certificate(host, cert_path, key_path)
                mode = 'letsencrypt'
                meta['owned_letsencrypt'] = True
                save_metadata(instance, meta)
                run(['systemctl', 'enable', '--now', 'certbot.timer'])
            write(nginx_file, nginx_text(instance, host, meta['port'], cert_path, key_path), 0o644)
            run(['nginx', '-t'])
            run(['systemctl', 'reload-or-restart', 'nginx'])
        else:
            mode = 'external'
            nginx_file.unlink(missing_ok=True)
            if old_nginx:
                run(['nginx', '-t'])
                run(['systemctl', 'reload', 'nginx'])
        settings(instance, {'web_enabled': '1', 'web_public_origin': 'https://' + host,
            'web_listen_host': '127.0.0.1', 'web_listen_port': str(meta['port']), 'web_trusted_proxies': '["127.0.0.1/32"]'})
        as_user(instance, ['-c', 'from web_tools.release import ensure_base; ensure_base(); '
                 'from core.web_ui import enable_web_cabinet_button; enable_web_cabinet_button()'])
        start(instance)
        with urllib.request.urlopen(f"http://127.0.0.1:{meta['port']}/health", timeout=5) as response:
            if not json.load(response).get('ready'):
                raise ValueError('Веб-сервис не готов')
        meta['web'] = {'domain': host, 'tls': mode}
        save_metadata(instance, meta)
    except BaseException:
        try:
            stop(instance)
            if saved_certs is not None:
                for item, content in saved_certs.items():
                    if content is None:
                        (ssl_dir / item).unlink(missing_ok=True)
                    else:
                        write(ssl_dir / item, content, 0o600)
            if old_nginx is None:
                nginx_file.unlink(missing_ok=True)
            else:
                write(nginx_file, old_nginx, 0o644)
            settings(instance, old_settings)
            if not external or old_nginx:
                try:
                    run(['nginx', '-t'], check=False)
                    run(['systemctl', 'reload', 'nginx'], check=False)
                except OSError as error:
                    print('Не удалось перезагрузить Nginx при восстановлении: ' + str(error), file=sys.stderr)
        finally:
            start(instance)
        raise
    telegram_menu(instance, 'https://' + host)
    print('Сайт и миниапп:', 'https://' + host)


def web_off(instance):
    meta, old = metadata(instance), settings(instance)
    config = owned_file(NGINX / ('yadrenovpn-' + instance + '.conf'), instance)
    previous = config.read_text() if config.exists() else None
    stop(instance)
    try:
        settings(instance, {**old, 'web_enabled': '0'})
        config.unlink(missing_ok=True)
        if previous:
            run(['nginx', '-t'])
            run(['systemctl', 'reload', 'nginx'])
        start(instance)
    except BaseException:
        settings(instance, old)
        if previous:
            write(config, previous, 0o644)
            run(['systemctl', 'reload', 'nginx'], check=False)
        start(instance)
        raise
    meta['web'] = None
    save_metadata(instance, meta)
    telegram_menu(instance)
    print('Сайт и миниапп отключены:', instance)


def remove(instance):
    folder = instance_path(instance)
    meta = metadata(instance)
    unit = owned_file(UNITS / service(instance), instance)
    nginx_file = owned_file(NGINX / ('yadrenovpn-' + instance + '.conf'), instance)
    run(['systemctl', 'disable', '--now', service(instance)], check=False)
    if run(['systemctl', 'is-active', '--quiet', service(instance)], check=False).returncode == 0:
        raise ValueError('Не удалось остановить экземпляр; удаление отменено')
    old_nginx = nginx_file.read_text() if nginx_file.exists() else None
    nginx_file.unlink(missing_ok=True)
    if old_nginx:
        try:
            run(['nginx', '-t'])
            run(['systemctl', 'reload', 'nginx'])
        except BaseException:
            write(nginx_file, old_nginx, 0o644)
            raise
    unit.unlink(missing_ok=True)
    if meta.get('owned_letsencrypt'):
        run(['certbot', 'delete', '--cert-name', 'yadreno-' + instance, '--non-interactive'])
    run(['systemctl', 'daemon-reload'])
    ssl_dir = no_links(CERTS / instance)
    if ssl_dir.exists():
        shutil.rmtree(ssl_dir)
    shutil.rmtree(no_links(folder))
    run(['userdel', user_name(instance)], check=False)
    print('Удалён экземпляр:', instance)


def show():
    print(f"{'Имя':24} {'Язык':7} {'Статус':14} {'Порт':6} Сайт / миниапп")
    state_labels = {'active': 'работает', 'inactive': 'остановлен', 'failed': 'ошибка',
                    'activating': 'запускается', 'deactivating': 'останавливается', 'reloading': 'перезагружается'}
    for instance in installed():
        value = metadata(instance)
        state = run(['systemctl', 'is-active', service(instance)], check=False, capture=True).stdout.strip()
        label = state_labels.get(state, 'неизвестно')
        print(f"{instance:24} {value['language']:7} {label:14} {value['port']:<6} {(value.get('web') or {}).get('domain', '—')}")


def dependencies():
    run(['apt-get', 'update'])
    run(['apt-get', 'install', '-y', 'python3', 'python3-venv', 'python3-pip', 'nginx', 'openssl', 'ca-certificates', 'certbot'])


def choose_instance():
    items = installed()
    if not items:
        raise ValueError('Нет установленных экземпляров')
    for number, item in enumerate(items, 1):
        print(f'{number}) {item}')
    selected = input('Номер экземпляра: ').strip()
    if not selected.isdecimal() or not 1 <= int(selected) <= len(items):
        raise ValueError('Неверный номер')
    return items[int(selected) - 1]


def interactive():
    while True:
        print('\n1) Установить экземпляр  2) Список/статус  3) Запустить  4) Остановить\n'
              '5) Перезапустить  6) Журнал  7) Домен и SSL сайта/миниаппа  8) Отключить сайт\n'
              '9) Обновить из локальной папки  10) Обновить все  11) Удалить один\n'
              '12) Удалить все  13) Зависимости  14) Откат/восстановление\n'
              '15) Восстановить базу SQLite  16) Продолжить прерванную установку  0) Выход')
        choice = input('Действие: ').strip()
        try:
            if choice == '0':
                return
            if choice == '1':
                instance = name(input('Имя, например vpn-en: ').strip())
                if (instance_path(instance) / 'instance.json').is_file():
                    resume_install(instance)
                    continue
                print('Языки:', ', '.join(json.loads((SOURCE / 'locales/languages.json').read_text())))
                language = input('Язык пользователей [en]: ').strip() or 'en'
                admins = [int(item.strip()) for item in input('Telegram ID администраторов через запятую: ').split(',')]
                token = getpass.getpass('Токен нового бота (скрытый ввод): ').strip()
                install(instance, language, admins, token, SOURCE)
            elif choice == '2':
                show()
            elif choice == '13':
                dependencies()
            elif choice in {'10', '12'}:
                if choice == '12':
                    if input('Будут удалены все базы, настройки и копии. Введите DELETE ALL: ') != 'DELETE ALL':
                        continue
                    for instance in installed():
                        remove(instance)
                else:
                    source = source_path(input(f'Локальная папка исходников [{SOURCE}]: ').strip() or SOURCE)
                    for instance in installed():
                        update(instance, source)
            else:
                instance = choose_instance()
                if choice in {'3', '5'}:
                    start(instance)
                elif choice == '4':
                    stop(instance)
                elif choice == '6':
                    run(['journalctl', '-u', service(instance), '-n', '100', '--no-pager'])
                elif choice == '7':
                    host = input('Новый домен: ').strip()
                    mode = input('SSL: 1) свои PEM  2) Let’s Encrypt  3) внешний прокси: ').strip()
                    if mode == '1':
                        web_setup(instance, host, certificate=input('Путь к fullchain.pem: ').strip(), key=input('Путь к privkey.pem: ').strip())
                    elif mode == '2':
                        print('Выпуск сертификата означает согласие с условиями Let’s Encrypt.')
                        web_setup(instance, host, email=input('Email для Let’s Encrypt: ').strip())
                    elif mode == '3':
                        web_setup(instance, host, external=True)
                    else:
                        raise ValueError('Неверный режим SSL')
                elif choice == '8':
                    web_off(instance)
                elif choice == '9':
                    update(instance, input(f'Локальная папка исходников [{SOURCE}]: ').strip() or SOURCE)
                elif choice == '11':
                    if input(f'Будут удалены данные {instance}. Введите его имя: ') == instance:
                        remove(instance)
                elif choice == '14':
                    print('Копии:', ', '.join(item.name for item in (instance_path(instance) / 'snapshots').glob('*') if item.is_dir()))
                    recover(instance, input('Имя копии (пусто — незавершённая операция): ').strip() or None)
                elif choice == '15':
                    source = input('Путь к файлу vpn_bot.db: ').strip()
                    if input('Будет заменена текущая база. Введите имя экземпляра: ') == instance:
                        restore_db(instance, source)
                elif choice == '16':
                    resume_install(instance)
                else:
                    raise ValueError('Неверный пункт меню')
        except (ValueError, RuntimeError, OSError, subprocess.SubprocessError) as error:
            print('Ошибка:', error)


class RussianArgumentParser(argparse.ArgumentParser):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs, add_help=False)
        self._positionals.title = 'аргументы'
        self._optionals.title = 'параметры'
        self.add_argument('-h', '--help', action='help', help='Показать справку и выйти')

    def format_help(self):
        return super().format_help().replace('usage:', 'Использование:', 1)

    def format_usage(self):
        return super().format_usage().replace('usage:', 'Использование:', 1)

    def error(self, message):
        self.print_usage(sys.stderr)
        self.exit(2, 'Некорректная команда или отсутствуют обязательные параметры. Справка: --help\n')


def parser():
    result = RussianArgumentParser(description='Локальное управление экземплярами YadrenoVPN (Ubuntu/Debian, root)')
    commands = result.add_subparsers(dest='command', metavar='КОМАНДА')
    commands.add_parser('deps', help='Установить системные зависимости')
    commands.add_parser('list', help='Список и статус')
    sub = commands.add_parser('install', help='Установка из локальной папки')
    sub.add_argument('name', metavar='ИМЯ')
    sub.add_argument('--language', default='en', help='Язык пользователей (по умолчанию en)')
    sub.add_argument('--admins', required=True, help='Telegram ID через запятую')
    sub.add_argument('--token-file', type=Path, help='Файл с токеном; без параметра — скрытый ввод')
    sub.add_argument('--source', type=Path, default=SOURCE)
    for command in ('start', 'stop', 'restart', 'status', 'logs', 'web-off', 'recover', 'resume-install'):
        sub = commands.add_parser(command)
        sub.add_argument('name')
    for command in ('update', 'remove'):
        sub = commands.add_parser(command)
        sub.add_argument('name', nargs='?')
        sub.add_argument('--all', action='store_true')
        if command == 'update':
            sub.add_argument('--source', type=Path, default=SOURCE)
        else:
            sub.add_argument('--yes', action='store_true', help='Подтвердить удаление выбранных данных')
    sub = commands.add_parser('rollback')
    sub.add_argument('name')
    sub.add_argument('snapshot')
    sub = commands.add_parser('restore-db')
    sub.add_argument('name')
    sub.add_argument('--file', required=True, type=Path)
    sub.add_argument('--yes', action='store_true')
    sub = commands.add_parser('web', help='Домен и SSL сайта/миниаппа')
    sub.add_argument('name')
    sub.add_argument('--domain', required=True)
    sub.add_argument('--cert', type=Path)
    sub.add_argument('--key', type=Path)
    sub.add_argument('--email', help='Выпустить Let’s Encrypt (согласие с условиями CA)')
    sub.add_argument('--external', action='store_true')
    return result


def main(argv=None):
    args = parser().parse_args(argv)
    if sys.platform != 'linux' or os.geteuid() != 0:
        raise ValueError('Запускайте на Linux через sudo bash install.sh')
    if not Path('/run/systemd/system').is_dir():
        raise ValueError('Требуется запущенный systemd')
    no_links(ROOT).mkdir(parents=True, exist_ok=True, mode=0o755)
    ROOT.chmod(0o711)
    import fcntl
    with no_links(ROOT / '.manager.lock').open('a') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise ValueError('Другая операция управления уже выполняется') from None
        if args.command is None:
            return interactive()
        if args.command == 'deps':
            return dependencies()
        if args.command == 'list':
            return show()
        if args.command == 'install':
            token = args.token_file.read_text().strip() if args.token_file else getpass.getpass('Токен бота: ').strip()
            return install(args.name, args.language, [int(item.strip()) for item in args.admins.split(',')], token, args.source)
        if args.command in {'update', 'remove'}:
            if bool(args.name) == args.all:
                raise ValueError('Укажите имя одного экземпляра либо --all')
            targets = installed() if args.all else [name(args.name)]
            if args.command == 'remove' and not args.yes:
                expected = 'DELETE ALL' if args.all else targets[0]
                if input(f'Удалить данные {", ".join(targets)}? Введите {expected}: ') != expected:
                    return
            for instance in targets:
                update(instance, args.source) if args.command == 'update' else remove(instance)
            return
        instance = name(args.name)
        metadata(instance)
        if args.command in {'start', 'restart'}:
            start(instance)
        elif args.command == 'stop':
            stop(instance)
        elif args.command == 'status':
            run(['systemctl', 'status', service(instance), '--no-pager'], check=False)
        elif args.command == 'logs':
            run(['journalctl', '-u', service(instance), '-n', '100', '--no-pager'])
        elif args.command == 'web':
            web_setup(instance, args.domain, certificate=args.cert, key=args.key, email=args.email, external=args.external)
        elif args.command == 'web-off':
            web_off(instance)
        elif args.command in {'recover', 'rollback'}:
            recover(instance, getattr(args, 'snapshot', None))
        elif args.command == 'resume-install':
            resume_install(instance)
        elif args.command == 'restore-db':
            if args.yes or input('Введите имя экземпляра для замены базы: ') == instance:
                restore_db(instance, args.file)


if __name__ == '__main__':
    try:
        main()
    except KeyboardInterrupt:
        print('\nОперация прервана.', file=sys.stderr)
        raise SystemExit(130)
    except (ValueError, RuntimeError, OSError, subprocess.SubprocessError) as error:
        print('Ошибка:', error, file=sys.stderr)
        raise SystemExit(1)
