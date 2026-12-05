"""The layout-seed search in sexos_build_trace.sh reuses the seed it saved last time.

A program whose code held refused bytes at the default layout is linked again with
SEX_LAYOUT_SEED=1, 2, ... The clean seed is saved next to the binary; the next build
tries it first and, when the binary comes out unchanged, skips the search. When the
binary changes, the search starts again from the default layout.
"""
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_wild_linker_flags as wild_tests  # noqa: E402
_setup_fixture = wild_tests._setup_fixture


class LayoutSeedReuseTests(unittest.TestCase):
    run_trace = wild_tests.WildLinkerFlagsTests._run_trace

    def _calls(self, root: Path):
        calls = [json.loads(line) for line in (root / 'cargo.jsonl').read_text().splitlines()]
        (root / 'cargo.jsonl').unlink()
        return [c['seed'] for c in calls]

    def test_saved_seed_skips_search_and_changed_binary_searches_again(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            _setup_fixture(root, fail_key_bytes_once=True)
            first = self.run_trace(root, {})
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            # kernel, then server/app/std each at the default layout and at seed 1.
            self.assertEqual(self._calls(root), [None, None, '1', None, '1', None, '1'])
            for name in ('srv_bin', 'app_bin', 'std_bin'):
                self.assertEqual((root / f'{name}.layout-seed').read_text().strip(), '1')

            # Nothing changed: one build each at the saved seed, no search.
            second = self.run_trace(root, {})
            self.assertEqual(second.returncode, 0, second.stdout + second.stderr)
            self.assertEqual(self._calls(root), [None, '1', '1', '1'])
            self.assertIn('unchanged at saved SEX_LAYOUT_SEED=1', second.stdout)

            # The server's binary changes: its search starts again from the default layout
            # (key_bytes now passes there) and saves seed 0.
            cargo = root / 'bin/cargo'
            cargo.write_text(cargo.read_text() + (
                'if "servers/linen/Cargo.toml" in sys.argv:\n'
                '    open("srv_bin", "ab").write(b"x")\n'
            ))
            third = self.run_trace(root, {})
            self.assertEqual(third.returncode, 0, third.stdout + third.stderr)
            self.assertEqual(self._calls(root), [None, '1', None, '1', '1'])
            self.assertEqual((root / 'srv_bin.layout-seed').read_text().strip(), '0')


if __name__ == '__main__':
    unittest.main()
