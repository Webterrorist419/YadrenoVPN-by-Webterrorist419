import io
import os
from pathlib import Path
import stat
import tempfile
import unittest
from unittest.mock import mock_open, patch
import urllib.error
import urllib.request
import zipfile

from deploy import github_install as installer


class GitHubInstallerTests(unittest.TestCase):
    def archive(self, extra=()):
        output = io.BytesIO()
        with zipfile.ZipFile(output, 'w') as archive:
            archive.writestr('owner-repository-commit/', '')
            for name in installer.REQUIRED_FILES:
                archive.writestr('owner-repository-commit/' + name, 'test source')
            for name, content in extra:
                if isinstance(name, str):
                    # Preserve malicious backslashes even on a Windows test host.
                    entry = zipfile.ZipInfo()
                    entry.filename = name
                    name = entry
                archive.writestr(name, content)
        return output.getvalue()

    def test_extracts_the_source_snapshot_without_the_github_prefix(self):
        with tempfile.TemporaryDirectory() as folder:
            source = installer.extract_source(self.archive(), Path(folder))
            self.assertEqual(source, Path(folder))
            for name in installer.REQUIRED_FILES:
                self.assertEqual((source / name).read_text(), 'test source')

    def test_rejects_escaping_paths_mixed_roots_and_duplicate_files_before_extracting(self):
        for name in ('owner-repository-commit/../../outside', '/absolute/file',
                     'owner-repository-commit/../outside', 'another-root/file',
                     'owner-repository-commit/folder\\outside',
                     'owner-repository-commit/install.sh'):
            with self.subTest(path=name), tempfile.TemporaryDirectory() as folder:
                with self.assertRaises(ValueError):
                    installer.extract_source(self.archive([(name, 'bad')]), Path(folder))
                self.assertEqual(list(Path(folder).iterdir()), [])

    def test_rejects_symlinks_before_extracting(self):
        link = zipfile.ZipInfo('owner-repository-commit/linked-file')
        link.create_system = 3
        link.external_attr = (stat.S_IFLNK | 0o777) << 16
        with tempfile.TemporaryDirectory() as folder:
            with self.assertRaises(ValueError):
                installer.extract_source(self.archive([(link, '/etc/passwd')]), Path(folder))
            self.assertEqual(list(Path(folder).iterdir()), [])

    def test_rejects_incomplete_or_oversized_source(self):
        with tempfile.TemporaryDirectory() as folder:
            with patch.object(installer, 'MAX_SOURCE_BYTES', 1), self.assertRaises(ValueError):
                installer.extract_source(self.archive(), Path(folder))
            output = io.BytesIO()
            with zipfile.ZipFile(output, 'w') as archive:
                archive.writestr('repository/install.sh', 'test source')
            with self.assertRaises(ValueError):
                installer.extract_source(output.getvalue(), Path(folder))

    def test_download_uses_a_public_url_without_authorization(self):
        with patch.object(installer.urllib.request, 'urlopen') as open_url:
            open_url.return_value.__enter__.return_value.read.return_value = b'archive'
            self.assertEqual(installer.download_source(), b'archive')
            request = open_url.call_args.args[0]
            self.assertEqual(request.full_url,
                'https://codeload.github.com/Webterrorist419/YadrenoVPN-by-Webterrorist419/zip/refs/heads/main')
            self.assertIsNone(request.get_header('Authorization'))

    def test_access_error_is_clear_and_contains_no_token(self):
        error = urllib.error.HTTPError('https://api.github.com/source', 404, 'Not Found', {}, None)
        with patch.object(installer.urllib.request, 'urlopen', side_effect=error):
            with self.assertRaisesRegex(RuntimeError, 'HTTP 404') as caught:
                installer.download_source()
        self.assertNotIn('test-token', str(caught.exception))

    def test_launches_the_local_installer_with_arguments_and_without_the_token(self):
        with patch.dict(os.environ, {installer.TOKEN_ENV: 'test-token'}), \
                patch.object(installer.sys, 'platform', 'linux'), \
                patch.object(installer.os, 'geteuid', return_value=0, create=True), \
                patch.object(installer, 'download_source', return_value=self.archive()) as download, \
                patch.object(installer.subprocess, 'run') as run:
            def execute(command, **kwargs):
                self.assertNotIn(installer.TOKEN_ENV, os.environ)
                self.assertEqual(command[0], 'bash')
                self.assertTrue(Path(command[1]).is_file())
                self.assertEqual(command[2:], ['list'])
                return type('Completed', (), {'returncode': 7})()
            run.side_effect = execute
            self.assertEqual(installer.main(['list']), 7)
            download.assert_called_once_with()

    def test_piped_start_reconnects_the_menu_to_the_terminal(self):
        with patch.object(installer.sys, 'platform', 'linux'), \
                patch.object(installer.os, 'geteuid', return_value=0, create=True), \
                patch.object(installer.sys.stdin, 'isatty', return_value=False), \
                patch.object(installer, 'download_source', return_value=self.archive()), \
                patch('builtins.open', mock_open()) as terminal, \
                patch.object(installer.subprocess, 'run') as run:
            run.return_value.returncode = 0
            self.assertEqual(installer.main([]), 0)
            terminal.assert_called_once_with('/dev/tty', 'r')
            self.assertIs(run.call_args.kwargs['stdin'], terminal.return_value)


if __name__ == '__main__':
    unittest.main()
