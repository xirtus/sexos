"""Verify SEXOS_LINKER=wild routing and default rust-lld flag preservation in sexos_build_trace.sh."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def _setup_fixture(root: Path, fail_key_bytes_once: bool = False) -> Path:
    (root / 'scripts').mkdir()
    (root / 'bin').mkdir()
    (root / 'out').mkdir()
    (root / 'target/wild/bin').mkdir(parents=True)
    shutil.copy(ROOT / 'scripts/sexos_build_trace.sh', root / 'scripts/trace.sh')
    shutil.copy(ROOT / 'scripts/build_input_receipt.py', root / 'scripts/build_input_receipt.py')
    (root / 'scripts/sex_std_source.py').write_text('print("/tmp/fake-std-src")\n')
    if fail_key_bytes_once:
        (root / 'scripts/key_bytes.py').write_text(
            'import pathlib, sys\n'
            'marker = pathlib.Path("kb_seen_" + pathlib.Path(sys.argv[1]).name)\n'
            'if not marker.exists():\n'
            '    marker.write_text("1")\n'
            '    sys.exit(1)\n'
            'sys.exit(0)\n'
        )
    else:
        (root / 'scripts/key_bytes.py').write_text('import sys\nsys.exit(0)\n')
    for name in ('kernel_bin', 'srv_bin', 'app_bin', 'std_bin'):
        (root / name).write_bytes(b'fixture')
    wild = root / 'target/wild/bin/ld.wild'
    wild.write_text('#!/bin/sh\nexit 0\n')
    wild.chmod(0o755)
    cargo = root / 'bin/cargo'
    cargo.write_text(
        '#!/usr/bin/env python3\n'
        'import json, os, sys\n'
        'with open("cargo.jsonl", "a") as f:\n'
        '    f.write(json.dumps({"rustflags": os.environ.get("RUSTFLAGS"), '
        '"seed": os.environ.get("SEX_LAYOUT_SEED"), "args": sys.argv[1:]}) + "\\n")\n'
    )
    cargo.chmod(0o755)
    spec = '\n'.join([
        'target = "x86_64-sex.json"',
        '[allowed]',
        'crates = ["sex-kernel", "servers/linen/Cargo.toml", "apps/jot/Cargo.toml", "apps/stdhello/Cargo.toml"]',
        '[[stage]]',
        'id = "s_kernel"',
        'action = "cargo_pkg"',
        'package = "sex-kernel"',
        'rustflags = ""',
        'source_artifact = "kernel_bin"',
        'dest_artifact = "out/kernel"',
        '[[stage]]',
        'id = "s_server"',
        'action = "cargo_manifest"',
        'manifest = "servers/linen/Cargo.toml"',
        'source_artifact = "srv_bin"',
        'dest_artifact = "out/linen"',
        '[[stage]]',
        'id = "s_app"',
        'action = "cargo_manifest"',
        'target = "x86_64-sex-app.json"',
        'manifest = "apps/jot/Cargo.toml"',
        'source_artifact = "app_bin"',
        'dest_artifact = "out/jot"',
        '[[stage]]',
        'id = "s_std"',
        'action = "cargo_manifest"',
        'target = "x86_64-sex-std.json"',
        'build_std = "std,panic_abort"',
        'manifest = "apps/stdhello/Cargo.toml"',
        'source_artifact = "std_bin"',
        'dest_artifact = "out/stdhello"',
    ])
    (root / 'spec.toml').write_text(spec + '\n')
    return wild


class WildLinkerFlagsTests(unittest.TestCase):
    def _run_trace(self, root: Path, extra_env: dict[str, str]) -> subprocess.CompletedProcess[str]:
        env = {k: v for k, v in os.environ.items() if not k.startswith('SEXOS_WILD') and k != 'SEXOS_LINKER'}
        env['SEXOS_TRACE_ACTIVE'] = '1'
        env['PATH'] = str(root / 'bin') + os.pathsep + env['PATH']
        env.update(extra_env)
        return subprocess.run(
            ['bash', 'scripts/trace.sh', 'spec.toml'],
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
        )

    def test_default_unset_preserves_exact_rust_lld_flags(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            _setup_fixture(root)
            res = self._run_trace(root, {})
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            calls = [json.loads(line) for line in (root / 'cargo.jsonl').read_text().splitlines()]
            self.assertEqual([c['rustflags'] for c in calls], [
                '-C link-arg=-Tkernel/linker.ld ',
                '-C relocation-model=pic -C link-arg=-pie ',
                '-C relocation-model=pic -C link-arg=-pie ',
                '-C relocation-model=pic -C link-arg=-pie ',
            ])

    def test_wild_default_switches_group1_programs_only(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            wild = _setup_fixture(root).resolve()
            res = self._run_trace(root, {'SEXOS_LINKER': 'wild', 'SEXOS_WILD_BIN': str(wild)})
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            calls = [json.loads(line) for line in (root / 'cargo.jsonl').read_text().splitlines()]
            self.assertEqual([c['rustflags'] for c in calls], [
                '-C link-arg=-Tkernel/linker.ld ',
                '-C relocation-model=pic -C link-arg=-pie ',
                f'-C linker={wild} -C relocation-model=pic -C link-arg=-pie ',
                '-C relocation-model=pic -C link-arg=-pie ',
            ])

    def test_wild_all_groups_and_layout_seed_retry_keep_wild_linker(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            wild = _setup_fixture(root, fail_key_bytes_once=True).resolve()
            res = self._run_trace(root, {
                'SEXOS_LINKER': 'wild',
                'SEXOS_WILD_GROUPS': 'all',
                'SEXOS_WILD_BIN': str(wild),
            })
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            calls = [json.loads(line) for line in (root / 'cargo.jsonl').read_text().splitlines()]
            # kernel (1) + server (seed 0 + seed 1) + app (seed 0 + seed 1) + std (seed 0 + seed 1) = 7
            self.assertEqual(len(calls), 7)
            self.assertEqual(calls[0]['rustflags'], f'-C linker={wild} -C link-arg=-Tkernel/linker.ld ')
            # Server retry passes --shuffle-sections while keeping -C linker=wild
            self.assertIn(f'-C linker={wild} -C relocation-model=pic -C link-arg=-pie ', calls[2]['rustflags'])
            self.assertIn('--shuffle-sections=.text*=1', calls[2]['rustflags'])
            self.assertEqual(calls[2]['seed'], '1')
            # Program retry keeps -C linker=wild with SEX_LAYOUT_SEED=1
            self.assertEqual(calls[4]['rustflags'], f'-C linker={wild} -C relocation-model=pic -C link-arg=-pie ')
            self.assertEqual(calls[4]['seed'], '1')

    def test_rejects_unknown_linker_or_missing_wild_binary(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            _setup_fixture(root)
            bad = self._run_trace(root, {'SEXOS_LINKER': 'mold'})
            self.assertNotEqual(bad.returncode, 0)
            self.assertIn('unsupported SEXOS_LINKER', bad.stdout + bad.stderr)

            missing = self._run_trace(root, {'SEXOS_LINKER': 'wild', 'SEXOS_WILD_BIN': '/nonexistent/ld.wild'})
            self.assertNotEqual(missing.returncode, 0)
            self.assertIn('missing executable', missing.stdout + missing.stderr)


if __name__ == '__main__':
    unittest.main()
