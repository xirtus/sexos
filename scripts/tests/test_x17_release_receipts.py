from pathlib import Path
import runpy
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
receipts = runpy.run_path(str(ROOT / 'tools/x17_release.py'))['spindle_receipts']


class ReleaseReceiptTests(unittest.TestCase):
    def test_same_boot_replay_completes_without_resending(self):
        self.check_replay(42, 'Saved 123 bytes')

    def test_new_boot_replay_is_refused(self):
        with self.assertRaisesRegex(RuntimeError, 'changed boot'):
            self.check_replay(43, 'Saved 123 bytes')

    def check_replay(self, second_tsc, expected):
        command = 'fetch http://example.test/app /bin/.sexos-ota-app-1234'
        with tempfile.TemporaryDirectory() as tmp:
            tether_root = Path(tmp)
            logs = tether_root / 'logs'
            logs.mkdir()
            (logs / 'first.log').write_text('[boot.kernel_entry] tsc=42\n')
            calls = []

            def send(*args):
                calls.append(args)
                (logs / 'second.log').write_text(
                    f'[boot.kernel_entry] tsc={second_tsc}\n'
                    'remote> fetch unrelated /bin/other\n'
                    'Saved 456 bytes\n'
                    f'remote> {command}\n'
                    f'{expected}\n'
                )
                return SimpleNamespace(returncode=0)

            with patch.dict(receipts.__globals__, {
                'TETHER': tether_root,
                'state': lambda: {'connected': True, 'session': 'first.log'},
                'session_name': lambda: 'second.log',
                'tether': send,
            }):
                reader = receipts(command, 1)
                try:
                    self.assertEqual(next(reader), expected)
                finally:
                    reader.close()
                    self.assertEqual(calls, [('send', command, '--wait', '0')])
