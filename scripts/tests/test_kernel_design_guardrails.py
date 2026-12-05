# SPDX-License-Identifier: GPL-3.0-only
"""Mechanical checks for docs/DESIGN_GUARDRAILS.md.

The kernel keeps mechanism only, never grows a Linux-shaped API, never links a
compatibility layer, and every Linux-code bridge has a row in docs/BRIDGE_LEDGER.md.
"""
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
KERNEL = ROOT / "kernel"

# Code lines of Rust under kernel/src, counted after rustfmt lays the code out its
# standard way. Comments and blank lines are free, and so is readable layout: joining
# statements on one line or deleting comments does not lower the count. Raising it is
# allowed: say why in the budget table of docs/DESIGN_GUARDRAILS.md in the same PR.
# The goal is 17,000 (half of the 2026-12-04 kernel); each shrink stage lowers it.
KERNEL_CODE_BUDGET = 35_100  # this branch still carries the GPU work's live kernel code

# Compatibility layers and userspace stacks: libraries a program links, never the kernel.
COMPAT_CRATES = {
    "sex-libc", "sex-std", "sex-app", "sex-net", "sex-tls", "sex-fetch",
    "relibc", "sexc", "tuxedo", "libsys",
}

# Kernel source files whose name says "Unix process model / Linux driver layer".
LINUX_SHAPED = re.compile(
    r"^(fork|pipe|exec|execve|signal|signals|socket|sockets|ioctl|errno|posix|"
    r"linux|dde|tuxedo|translator|vfs|tty)\.rs$"
)


def kernel_sources():
    return sorted(p for p in (KERNEL / "src").rglob("*") if p.is_file())


def code_lines(text):
    """Lines that hold code: not blank, not only a comment."""
    count, in_block = 0, False
    for line in text.splitlines():
        s = line.strip()
        if in_block:
            in_block = "*/" not in s
        elif s.startswith("/*"):
            in_block = "*/" not in s
        elif s and not s.startswith("//"):
            count += 1
    return count


def formatted_kernel_code_lines():
    """kernel/src copied aside, laid out by rustfmt, then counted."""
    with tempfile.TemporaryDirectory() as tmp:
        copy = Path(tmp) / "src"
        shutil.copytree(KERNEL / "src", copy)
        files = sorted(str(p) for p in copy.rglob("*.rs"))
        try:
            done = subprocess.run(
                ["rustfmt", "--edition", "2021", "--config", "skip_children=true,max_width=100", *files],
                cwd=ROOT, capture_output=True, text=True)
        except FileNotFoundError:
            done = None
        if done is None or done.returncode != 0:
            raise AssertionError(
                "the kernel code budget needs rustfmt: run `rustup component add rustfmt` "
                "in the repository folder\n" + (done.stderr[-2000:] if done else ""))
        return sum(code_lines(Path(f).read_text(errors="replace")) for f in files)


class KernelGuardrails(unittest.TestCase):
    def test_gpu_recovery_code_is_only_in_diagnostic_kernels(self):
        """kernel/gpu-recovery is not counted by the budget, so it must never be in an
        ordinary kernel: every file there is pulled in by a `#[path]` module that sits
        directly under a `diagnostic-gpu-*` feature gate, and no default feature exists."""
        manifest = (KERNEL / "Cargo.toml").read_text()
        self.assertNotRegex(manifest, r"(?m)^default\s*=", "the kernel must have no default features")
        sources = "\n".join(p.read_text(errors="replace") for p in kernel_sources() if p.suffix == ".rs")
        for path in sorted((KERNEL / "gpu-recovery").glob("*.rs")):
            uses = re.findall(r'(#\[cfg\([^\n]*\)\]\n)\s*#\[path = "[./]*gpu-recovery/%s"\]' % re.escape(path.name), sources)
            self.assertEqual(len(uses), 1, f"{path.name} must be included exactly once, under a cfg gate")
            self.assertIn('feature = "diagnostic-gpu-', uses[0], f"{path.name} is not behind a diagnostic feature")

    def test_kernel_does_not_depend_on_compat_layers(self):
        manifest = tomllib.loads((KERNEL / "Cargo.toml").read_text())
        names = set()
        def collect(table):
            for key in ("dependencies", "build-dependencies", "dev-dependencies"):
                names.update(table.get(key, {}).keys())
        collect(manifest)
        for target in manifest.get("target", {}).values():
            collect(target)
        self.assertEqual(sorted(names & COMPAT_CRATES), [],
                         "the kernel must not link a compatibility layer (DESIGN_GUARDRAILS 2)")

    def test_no_linux_shaped_kernel_modules(self):
        bad = [str(p.relative_to(ROOT)) for p in kernel_sources() if LINUX_SHAPED.match(p.name)]
        self.assertEqual(bad, [], "fork/pipe/socket/... belong in a library or server (DESIGN_GUARDRAILS 2)")

    def test_no_stray_files_in_kernel_source(self):
        bad = [str(p.relative_to(ROOT)) for p in kernel_sources()
               if ".bak" in p.name or p.suffix == ".patch" or ":" in p.name]
        self.assertEqual(bad, [], "backups and editor leftovers do not live in kernel/src")

    def test_kernel_code_budget(self):
        lines = formatted_kernel_code_lines()
        self.assertLessEqual(lines, KERNEL_CODE_BUDGET,
                             f"kernel/src has {lines} formatted code lines; over budget. Move the feature "
                             "to a server, or raise the budget with a reason in docs/DESIGN_GUARDRAILS.md. "
                             "Comments do not count, so keep them.")

    def test_code_lines_skip_comments(self):
        self.assertEqual(code_lines("// a\n\nlet x = 1; // b\n/* c\n d */\n/// e\nfn f() {}\n"), 2)


    def test_kernel_never_runs_firmware_aml(self):
        # AML is untrusted firmware code: it runs in the ring-3 sexacpi server, under PKU.
        # The kernel parses static tables only (DESIGN_GUARDRAILS 1, audit item A).
        bad = [str(p.relative_to(ROOT)) for p in kernel_sources() if p.suffix == ".rs"
               and re.search(r"\bInterpreter\s*::\s*new\b|aml::Interpreter|\.evaluate(_if_present)?\s*\(",
                             p.read_text(errors="replace"))]
        self.assertEqual(bad, [], "firmware AML belongs in servers/sexacpi, not the kernel")


class BridgeLedger(unittest.TestCase):
    def test_every_bridge_has_a_ledger_row(self):
        ledger = (ROOT / "docs" / "BRIDGE_LEDGER.md").read_text()
        bridges_table = ledger.split("## 1.", 1)[1].split("## 2.", 1)[0]
        missing = []
        for manifest_path in sorted(ROOT.glob("*/*/Cargo.toml")):
            top = manifest_path.parts[len(ROOT.parts)]
            if top not in ("crates", "servers", "apps"):
                continue
            component = manifest_path.parent
            rel = str(component.relative_to(ROOT))
            if rel == "servers/tuxedo":
                continue  # the adapter itself, not a bridge
            try:
                manifest = tomllib.loads(manifest_path.read_text())
            except tomllib.TOMLDecodeError:
                continue
            licence = manifest.get("package", {}).get("license", "")
            deps = set(manifest.get("dependencies", {}).keys())
            gpl2_only = "GPL-2.0-only" in licence or any(
                "SPDX-License-Identifier: GPL-2.0-only" in p.read_text(errors="replace")[:400]
                for p in component.rglob("*") if p.suffix in (".rs", ".c", ".h") and p.is_file())
            if gpl2_only or "tuxedo" in deps:
                if rel not in bridges_table:
                    missing.append(rel)
        self.assertEqual(missing, [],
                         "Linux-code bridges need a row with their REA replacement in docs/BRIDGE_LEDGER.md")


class NoBackupFiles(unittest.TestCase):
    """Editor/script backups (`main.rs.bak.foo_v1`) belong in git history, not the tree."""

    SOURCE_DIRS = ("kernel/", "servers/", "apps/", "crates/", "scripts/")

    def test_no_bak_files_in_source_dirs(self):
        try:
            tracked = subprocess.run(["git", "ls-files"], cwd=ROOT, capture_output=True, text=True, check=True).stdout.splitlines()
        except (OSError, subprocess.CalledProcessError):
            tracked = [str(p.relative_to(ROOT)) for d in self.SOURCE_DIRS for p in (ROOT / d).rglob("*.bak*")]
        bak = [p for p in tracked if p.startswith(self.SOURCE_DIRS) and re.search(r"\.bak(\.|$|_)|\.bak\d", Path(p).name)]
        self.assertEqual(bak, [], "delete backup files; git keeps the history")


if __name__ == "__main__":
    unittest.main()
