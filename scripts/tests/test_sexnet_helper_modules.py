"""Host tests of the standalone sexnet helper modules (W3-W19 networking helpers).

Each module is plain `no_std`-compatible Rust with its own `#[cfg(test)]` suite;
this compiles the exact file with `rustc --test` and runs it.
"""
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SERVER = ROOT / 'servers' / 'sexnet' / 'src'
MODULES = ('dns_cache', 'doh_doq', 'loopback', 'portal', 'qos_shaper', 'tcp_autotune', 'vpn_policy', 'x9_mux',)


class SexnetHelperModules(unittest.TestCase):
    def test_module_suites_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            for name in MODULES:
                with self.subTest(module=name):
                    binary = Path(tmp) / name
                    subprocess.run(
                        ['rustc', '--edition=2021', '--test', '-C', 'overflow-checks=on',
                         str(SERVER / f'{name}.rs'), '-o', str(binary)],
                        check=True, capture_output=True, text=True)
                    run = subprocess.run([str(binary), '-q'], capture_output=True, text=True)
                    self.assertEqual(run.returncode, 0, run.stdout + run.stderr)


if __name__ == '__main__':
    unittest.main()
