from pathlib import Path
import runpy
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
receipts = runpy.run_path(str(ROOT / 'tools/x17_release.py'))['spindle_receipts']
stage_pack = receipts.__globals__['stage_nvidia_pack']


class ReleaseReceiptTests(unittest.TestCase):
    def test_early_nvidia_boot_still_refreshes_apps(self):
        calls = []

        def stage_files(*command, **kwargs):
            if command[0] == 'gh':
                (Path(command[-1]) / 'image.tar.zst').touch()
            elif command[0] == 'tar':
                tree = Path(command[command.index('-C') + 1]) / 'iso_root'
                (tree / 'programs').mkdir(parents=True)
                (tree / 'firmware').mkdir()
                for filename in ('boot.img', 'programs/first', 'firmware/NVGSP.PAK'):
                    (tree / filename).write_bytes(b'fixture')
            elif command[0] == 'cargo':
                (Path(command[-1]) / 'sexos-update.txt').write_text('fixture')
            else:
                self.fail(f'Unexpected command {command}')

        def nvidia_boot(args):
            self.assertEqual(args.nvidia_pack.read_bytes(), b'fixture')
            calls.append('nvidia')

        with patch.dict(receipts.__globals__, {
            'state': lambda: {'connected': True},
            'log_text': lambda: '[files.update.healthy] slot=A trial=None version=82 unchanged=1\n',
            'sh': stage_files,
            'nvidia_receipt': nvidia_boot,
            'fetch_program': lambda host, port, program: calls.append(program.name),
        }), patch.object(sys, 'argv', [
            'x17_release.py', '--run', 'fixture', '--version', '82', '--port', '0',
            '--skip-update', '--fetch-programs', '--nvidia', '--nvidia-first',
        ]):
            receipts.__globals__['main']()
        self.assertEqual(calls, ['nvidia', 'first'])

    def test_reuses_matching_pack_and_checks_new_pack_before_replacing(self):
        with tempfile.TemporaryDirectory() as tmp:
            pack = Path(tmp) / 'NVGSP.PAK'
            pack.write_bytes(b'hello')
            expected = (5, 0xa430d84680aabd0b)
            calls = []
            checksums = [expected, None, (5, 0), None, expected]
            with patch.dict(stage_pack.__globals__, {
                'spindle_file_sum': lambda path, **kwargs: checksums.pop(0),
                'fetch_exact': lambda *args: calls.append(('fetch', *args)),
                'replace_staged': lambda *args: calls.append(('move', *args)),
                'uuid4': lambda: SimpleNamespace(hex='0' * 32),
            }):
                stage_pack('127.0.0.1', 80, pack)
                self.assertEqual(calls, [])
                with self.assertRaisesRegex(RuntimeError, 'checksum does not match'):
                    stage_pack('127.0.0.1', 80, pack)
                self.assertEqual([call[0] for call in calls], ['fetch'])
                stage_pack('127.0.0.1', 80, pack)
                self.assertEqual([call[0] for call in calls], ['fetch', 'fetch', 'move'])
                self.assertEqual(calls[-1][-1], '/NVGSP.PAK')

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
            (logs / 'first.log').write_text('[boot.kernel_entry] tsc=42\n--- spindle ---\n')
            calls = []

            def send(*args):
                calls.append(args)
                (logs / 'second.log').write_text(
                    f'[boot.kernel_entry] tsc={second_tsc}\n'
                    '--- spindle ---\n'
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

    def test_incomplete_boot_transcript_never_sends_a_command(self):
        with tempfile.TemporaryDirectory() as tmp:
            tether_root = Path(tmp)
            logs = tether_root / 'logs'
            logs.mkdir()
            (logs / 'short.log').write_text('[boot.kernel_entry] tsc=42\n')
            calls = []
            with patch.dict(receipts.__globals__, {
                'TETHER': tether_root,
                'state': lambda: {'connected': True, 'session': 'short.log'},
                'session_name': lambda: 'new.log',
                'tether': lambda *args: calls.append(args),
            }):
                with self.assertRaisesRegex(RuntimeError, 'before the command was sent'):
                    next(receipts('mv staging installed', 1))
            self.assertEqual(calls, [])
