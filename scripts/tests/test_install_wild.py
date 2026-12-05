"""Exercise native Wild source preparation after restoring the host install."""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class WildInstallTests(unittest.TestCase):
    def test_cached_linker_can_restore_missing_patched_source(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            installer = root / "scripts/install_wild.sh"
            installer.parent.mkdir()
            shutil.copyfile(ROOT / "scripts/install_wild.sh", installer)
            native = root / "scripts/selfbuild/build_wild_sexos.sh"
            native.parent.mkdir()
            shutil.copyfile(ROOT / "scripts/selfbuild/build_wild_sexos.sh", native)
            # The native build copies its own Rust sources in before Cargo runs.
            for name in ("wild_native_main.rs", "wild_safe_elf.rs"):
                shutil.copyfile(ROOT / "scripts/selfbuild" / name, native.parent / name)
            (root / "rust-toolchain.toml").write_text("")
            # Stop immediately before the native Cargo build, after copying its lockfile.
            (root / "scripts/sex_std_source.py").write_text("raise SystemExit(23)\n")
            patch = root / "patches/wild/0001-test.patch"
            patch.parent.mkdir(parents=True)
            patch.write_text("--- a/libwild/example\n+++ b/libwild/example\n@@ -1 +1 @@\n-upstream\n+patched\n")

            upstream = root / "upstream"
            subprocess.run(["git", "init", "-q", str(upstream)], check=True)
            (upstream / "libwild").mkdir()
            (upstream / "libwild/example").write_text("upstream\n")
            (upstream / "Cargo.lock").write_text("pinned lockfile\n")
            subprocess.run(["git", "add", "."], cwd=upstream, check=True)
            subprocess.run([
                "git", "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "-qm", "fixture",
            ], cwd=upstream, check=True)
            rev = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=upstream, text=True).strip()

            prefix = root / "prefix"
            binary = prefix / "bin/wild"
            binary.parent.mkdir(parents=True)
            binary.write_text('#!/bin/sh\necho "Wild fixture"\n')
            binary.chmod(0o755)
            digest = hashlib.sha256(patch.name.encode() + b"\0" + patch.read_bytes() + b"\0").hexdigest()
            (prefix / "source-pin").write_text(f"{rev}:{digest}\n")

            work = root / "work"
            guest = root / "guest"
            env = dict(os.environ, WILD_REPO=str(upstream), WILD_COMMIT=rev, WILD_WORK_DIR=str(work),
                       SEXOS_WILD_PREFIX=str(prefix), WILD_GUEST_CRATE_DIR=str(guest))
            subprocess.run(["bash", str(installer)], env=env, check=True, capture_output=True)
            self.assertFalse(work.exists())
            built = subprocess.run(["bash", str(native)], env=env, capture_output=True, text=True)
            self.assertEqual(built.returncode, 23, built.stdout + built.stderr)
            self.assertEqual((guest / "Cargo.lock").read_bytes(), (upstream / "Cargo.lock").read_bytes())
            self.assertEqual((work / "libwild/example").read_text(), "patched\n")
