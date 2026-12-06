"""Run as Linux root to exercise the editor under an unprivileged UID."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


@unittest.skipUnless(sys.platform == 'linux' and hasattr(os, 'geteuid') and os.geteuid() == 0,
                     'Requires Linux root to switch to an unprivileged account')
class LinuxEditorPathTests(unittest.TestCase):
    def setUp(self):
        import pwd
        self.account = pwd.getpwnam('nobody')
        self.temporary = tempfile.TemporaryDirectory(prefix='yadreno-editor-path-check-')
        self.root = Path(self.temporary.name)
        self.root.chmod(0o711)
        instance = self.root / 'bot-ru'
        instance.mkdir(mode=0o750)
        os.chown(instance, 0, self.account.pw_gid)
        self.app = instance / 'app'
        self.app.mkdir(mode=0o755)
        (self.app / 'web').mkdir(mode=0o755)
        self.sources = self.app / 'web/src'
        self.sources.mkdir(mode=0o755)
        (self.sources / 'main.ts').write_bytes(b'export const ready = true;')
        (self.sources / 'main.ts').chmod(0o644)
        self.custom = self.app / 'custom_web'
        self.custom.mkdir(mode=0o700)
        os.chown(self.custom, self.account.pw_uid, self.account.pw_gid)
        private = self.root / 'another-bot'
        private.mkdir(mode=0o700)
        self.secret = private / 'database.sqlite'
        self.secret.write_bytes(b'other instance data')
        self.secret.chmod(0o600)

    def tearDown(self):
        self.temporary.cleanup()

    def child(self, program):
        return subprocess.run([sys.executable, '-c', program,
            str(Path(__file__).resolve().parents[1]), str(self.sources), str(self.custom),
            str(self.root), str(self.secret)], user=self.account.pw_uid,
            group=self.account.pw_gid, extra_groups=[], capture_output=True, text=True,
            env={**os.environ, 'PYTHONDONTWRITEBYTECODE': '1'})

    def test_read_and_edit_through_execute_only_parent(self):
        result = self.child('''
import os, sys
sys.path.insert(0, sys.argv[1])
from web_tools.editor_files import scan_sources, read_regular, write_regular, remove_regular
assert scan_sources(sys.argv[2]) == {'main.ts': b'export const ready = true;'}
write_regular(sys.argv[3], 'src/custom.ts', b'export const custom = true;')
assert read_regular(sys.argv[3], 'src/custom.ts') == b'export const custom = true;'
assert scan_sources(sys.argv[3]) == {'src/custom.ts': b'export const custom = true;'}
remove_regular(sys.argv[3], 'src/custom.ts')
assert scan_sources(sys.argv[3]) == {}
for operation in (lambda: os.listdir(sys.argv[4]), lambda: open(sys.argv[5], 'rb')):
    try:
        operation()
    except PermissionError:
        pass
    else:
        raise AssertionError('instance isolation was lost')
''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.root.stat().st_mode & 0o777, 0o711)
        self.assertEqual(self.app.parent.stat().st_mode & 0o777, 0o750)

    def test_symlink_ancestor_is_still_rejected(self):
        alias = self.app / 'alias'
        alias.symlink_to(self.sources, target_is_directory=True)
        result = self.child('''
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from web_tools.editor_files import scan_sources
try:
    scan_sources(Path(sys.argv[2]).parents[1] / 'alias')
except ValueError:
    pass
else:
    raise AssertionError('symbolic link was accepted')
''')
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_hardlinked_source_is_still_rejected(self):
        os.link(self.sources / 'main.ts', self.sources / 'duplicate.ts')
        result = self.child('''
import sys
sys.path.insert(0, sys.argv[1])
from web_tools.editor_files import scan_sources
try:
    scan_sources(sys.argv[2])
except ValueError:
    pass
else:
    raise AssertionError('hardlinked file was accepted')
''')
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_prepare_shipped_ui_under_service_uid(self):
        from deploy import manage
        source = Path(__file__).resolve().parents[1]
        app = self.app.parent / 'full-app'
        app.mkdir(mode=0o755)
        manage.copy_tree(source / 'web', app / 'web', exclude={
            'node_modules', 'dist', '__pycache__', '.cache',
        })
        (app / 'web_tools').mkdir(mode=0o755)
        (app / 'locales').mkdir(mode=0o755)
        for name in ('web_tools/service_worker.js', 'web_tools/compatibility.json',
                     'web_tools/toolchain.json', 'locales/languages.json'):
            if (source / name).is_file():
                (app / name).write_bytes((source / name).read_bytes())
                (app / name).chmod(0o644)
        for name in ('custom_web', 'web_runtime'):
            (app / name).mkdir(mode=0o700)
            os.chown(app / name, self.account.pw_uid, self.account.pw_gid)
        result = self.child('''
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from web_tools.release import ensure_base
from web_tools.publication import read_pointer
root = Path(sys.argv[2]).parents[2] / 'full-app'
ensure_base(root)
pointer = read_pointer(root / 'web_runtime')
assert pointer['current'], 'shipped UI was not activated'
again = ensure_base(root)
assert again['changed'] is False, 'repeated bootstrap must preserve the active UI'
assert read_pointer(root / 'web_runtime') == pointer
''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.root.stat().st_mode & 0o777, 0o711)


if __name__ == '__main__':
    unittest.main()
