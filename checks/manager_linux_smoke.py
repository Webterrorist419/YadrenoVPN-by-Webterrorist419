"""Isolated real systemd install/update/rollback/remove test; Linux root only.

Uses two dummy bots without network calls and an empty requirements file.
Does not use production /opt/yadrenovpn or production instance names.
"""
from contextlib import closing
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from deploy import manage


def main():
    assert sys.platform == 'linux' and os.geteuid() == 0
    previous_umask = os.umask(0o077)
    suffix = uuid.uuid4().hex[:8]
    manage.ROOT = Path('/opt/yadrenovpn-codex-check-' + suffix)
    manage.ROOT.mkdir(mode=0o755)
    temporary = Path(tempfile.mkdtemp(prefix='yadreno-check-'))
    temporary.chmod(0o755)
    source = temporary / 'source'
    source.mkdir()
    (source / 'database').mkdir()
    (source / 'database/__init__.py').write_text('')
    (source / 'locales').mkdir()
    (source / 'locales/languages.json').write_text(json.dumps({'en':{},'fa':{}}))
    (source / 'requirements.txt').write_text('')
    (source / 'config.py.example').write_text('RETRY_CONFIG={"max_attempts":3}\n')
    (source / 'database/migrations.py').write_text('''
import os, sqlite3
def run_migrations(*, snapshot=True):
    with sqlite3.connect(os.environ['YADRENO_DATABASE_PATH']) as conn:
        conn.execute('CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY,value TEXT)')
''')
    program = '''
import os,time
from pathlib import Path
Path(os.environ['YADRENO_READY_FILE']).write_text('ready')
while True: time.sleep(1)
'''
    (source / 'main.py').write_text(program)
    names = ['cxen-' + suffix, 'cxfa-' + suffix]
    original_start = manage.start
    manage.start = lambda instance, **kwargs: original_start(instance, timeout=4)
    try:
        original_prepare = manage.prepare_venv
        def interrupted(instance, folder, app, **kwargs):
            folder.mkdir()
            manage.own(folder,instance)
            (folder/'partial').write_text('kept')
            raise RuntimeError('expected first-install failure')
        manage.prepare_venv = interrupted
        try:
            manage.install(names[0],'en',[1],'123456789:TEST_TOKEN_IS_NOT_REAL_1234567890000',source)
        except RuntimeError as error:
            assert str(error)=='expected first-install failure'
        else:
            raise AssertionError('first install should have been interrupted')
        finally:
            manage.prepare_venv = original_prepare
        saved_config = (manage.instance_path(names[0])/'app/config.py').read_text()
        manage.resume_install(names[0])
        assert manage.metadata(names[0])['install_status']=='ready'
        assert (manage.instance_path(names[0])/'app/config.py').read_text()==saved_config
        assert len(list(manage.instance_path(names[0]).glob('venv-incomplete-*/partial')))==1
        manage.install(names[1],'fa',[1],'123456790:TEST_TOKEN_IS_NOT_REAL_1234567890000',source)
        assert manage.metadata(names[0])['port'] != manage.metadata(names[1])['port']
        folder = manage.instance_path(names[0])
        # A service account cannot modify product sources or read another bot's DB.
        denied = manage.run(['runuser','-u',manage.user_name(names[0]),'--','python3','-c',
            'from pathlib import Path; Path(' + repr(str(folder/'app/main.py')) + ').write_text("bad")'], check=False, capture=True)
        assert denied.returncode != 0
        other_db = manage.instance_path(names[1])/'data/vpn_bot.db'
        denied = manage.run(['runuser','-u',manage.user_name(names[0]),'--','cat',other_db], check=False, capture=True)
        assert denied.returncode != 0
        (source/'bad-link').symlink_to('/etc/passwd')
        try:
            manage.copy_tree(source,temporary/'rejected-tree')
        except ValueError:
            pass
        else:
            raise AssertionError('unsafe source link was accepted')
        (source/'bad-link').unlink()
        with closing(sqlite3.connect(folder / 'data/vpn_bot.db')) as conn, conn:
            conn.execute("INSERT INTO settings VALUES('persistent','kept')")
        original_config = (folder / 'app/config.py').read_text()
        secret = folder / 'app/web_runtime/test-private-key'
        secret.write_text('test-only private state')
        secret.chmod(0o600)
        manage.own(secret,names[0])
        (source / 'main.py').write_text('# version 2\n' + program)
        manage.update(names[0], source)
        assert (folder / 'app/main.py').read_text().startswith('# version 2')
        assert (folder / 'app/config.py').read_text() == original_config
        assert secret.stat().st_mode & 0o777 == 0o600
        with closing(sqlite3.connect(folder / 'data/vpn_bot.db')) as conn:
            assert conn.execute("SELECT value FROM settings WHERE key='persistent'").fetchone()[0] == 'kept'
        (source / 'main.py').write_text("raise RuntimeError('expected failed update')\n")
        try:
            manage.update(names[0], source)
        except RuntimeError:
            pass
        else:
            raise AssertionError('failed candidate unexpectedly accepted')
        assert (folder / 'app/main.py').read_text().startswith('# version 2')
        assert manage.run(['systemctl','is-active','--quiet',manage.service(names[0])],check=False).returncode == 0
        # Validate SSL mismatch handling against real OpenSSL, without ACME.
        cert, key = temporary / 'cert.pem', temporary / 'key.pem'
        manage.run(['openssl','req','-x509','-newkey','rsa:2048','-nodes','-days','1',
                    '-subj','/CN=vpn.example','-addext','subjectAltName=DNS:vpn.example',
                    '-keyout',key,'-out',cert],capture=True)
        manage.validate_certificate('vpn.example',cert,key)
        try:
            manage.validate_certificate('wrong.example',cert,key)
        except (ValueError,subprocess.CalledProcessError):
            pass
        else:
            raise AssertionError('certificate hostname mismatch was accepted')
        manage.remove(names[0])
        assert names[1] in manage.installed()
        assert manage.run(['systemctl','is-active','--quiet',manage.service(names[1])],check=False).returncode == 0
        manage.remove(names[1])
        assert manage.installed() == []
        print('LINUX LIFECYCLE: PASS (umask 077, interrupted install/resume, two instances, ports, update, failure rollback, SSL, isolated removal)')
    finally:
        for instance in list(manage.installed()):
            manage.remove(instance)
        assert manage.ROOT.parent == Path('/opt') and manage.ROOT.name.startswith('yadrenovpn-codex-check-')
        shutil.rmtree(manage.ROOT)
        shutil.rmtree(temporary)
        os.umask(previous_umask)


if __name__ == '__main__':
    main()
