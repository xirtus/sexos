# SPDX-License-Identifier: GPL-3.0-only
"""Host unit tests for SexOS LLVM 22.1.8 & Clang self-hosting build infrastructure."""
import ast
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
import key_bytes  # noqa: E402
from selfbuild.link_llvm_tool import link_tool


class SelfbuildLlvmTests(unittest.TestCase):
    def test_build_script_syntax_and_flags(self):
        script = ROOT / "scripts/selfbuild/build_llvm_sexos.sh"
        self.assertTrue(script.is_file(), "missing build_llvm_sexos.sh")
        subprocess.run(["bash", "-n", str(script)], check=True)
        text = script.read_text()
        for required in (
            "52ed14fcd56afc30f9cccd8ca8ce237c2eef7e04",
            "-DCLANG_SPAWN_CC1=OFF",
            "-DLLVM_ENABLE_EH=OFF",
            "-DLLVM_ENABLE_UNWIND_TABLES=OFF",
            "-DLLVM_ENABLE_RTTI=OFF",
            '-DLLVM_TARGETS_TO_BUILD="X86"',
            "-DCLANG_ENABLE_STATIC_ANALYZER=OFF",
            "-DCLANG_PLUGIN_SUPPORT=OFF",
            '-DCMAKE_ASM_FLAGS="$LLVM_C_FLAGS"',
            "MAX_PROGRAM_BYTES=$((64 * 1024 * 1024))",
            "scripts/key_bytes.py",
        ):
            self.assertIn(required, text, f"build_llvm_sexos.sh missing {required}")

    def test_llvm_sexos_patch_covers_inprocess_and_capability_paths(self):
        patch = ROOT / "patches/llvm-sexos/0001-sexos-inprocess-and-unix.patch"
        self.assertTrue(patch.is_file(), "missing 0001-sexos-inprocess-and-unix.patch")
        text = patch.read_text()
        for expected in (
            "clang/lib/Driver/Driver.cpp",
            "clang/tools/driver/driver.cpp",
            "llvm/lib/Support/Path.cpp",
            "llvm/lib/Support/Unix/Path.inc",
            "llvm/lib/Support/Unix/Program.inc",
            "llvm/include/llvm/ADT/bit.h",
            "libcxx/include/__config",
            "libcxx/src/random.cpp",
            "defined(__sexos__)",
            "_LIBCPP_USING_GETENTROPY",
            'starts_with("@/")',
            "remove_fatal_error_handler()",
        ):
            self.assertIn(expected, text, f"patch missing {expected}")

    def test_host_wrapper_crate_manifest_and_argv0(self):
        host_dir = ROOT / "scripts/selfbuild/llvm-sexos-host"
        manifest = tomllib.loads((host_dir / "Cargo.toml").read_text())
        self.assertEqual(manifest["package"]["license"], "GPL-3.0-only")
        bins = {b["name"]: b["path"] for b in manifest.get("bin", [])}
        self.assertEqual(
            set(bins.keys()),
            {"clang", "llvm-ar", "clangprobe"},
        )
        deps = set(manifest.get("dependencies", {}).keys())
        self.assertEqual(deps, {"sex-std", "sex-libc"})

        clang_rs = (host_dir / "src/bin/clang.rs").read_text()
        ar_rs = (host_dir / "src/bin/llvm-ar.rs").read_text()
        self.assertIn('"/bin/clang"', clang_rs)
        self.assertIn('"/bin/llvm-ar"', ar_rs)

    def test_llvm_config_sexos_wrapper(self):
        cfg = ROOT / "scripts/selfbuild/llvm-config-sexos"
        self.assertTrue(cfg.is_file(), "missing llvm-config-sexos")
        subprocess.run(["bash", "-n", str(cfg)], check=True)

        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            (out_dir / "lib").mkdir()
            (out_dir / "include").mkdir()
            for lib in ("libLLVMCore.a", "libLLVMSupport.a", "libLLVMX86CodeGen.a"):
                (out_dir / "lib" / lib).write_bytes(b"!<arch>\n")

            env = {**os.environ, "SEXOS_LLVM_OUT_DIR": str(out_dir)}
            res = subprocess.run(
                [
                    "bash",
                    str(cfg),
                    "--version",
                    "--host-target",
                    "--targets-built",
                    "--has-rtti",
                    "--shared-mode",
                    "--link-static",
                    "--libs",
                    "--system-libs",
                    "x86",
                    "ipo",
                ],
                env=env,
                capture_output=True,
                text=True,
                check=True,
            )
            lines = res.stdout.strip().splitlines()
            self.assertEqual(lines[0], "22.1.8-rust-sexos")
            self.assertEqual(lines[1], "x86_64-unknown-hermit")
            self.assertEqual(lines[2], "X86")
            self.assertEqual(lines[3], "NO")
            self.assertEqual(lines[4], "static")
            self.assertEqual(lines[5], "-lLLVMCore -lLLVMSupport -lLLVMX86CodeGen")
            self.assertEqual(lines[6], "-lc++ -lc++abi")

            shared = subprocess.run(
                ["bash", str(cfg), "--link-shared"],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(shared.returncode, 0)

    def test_clang_sexos_gate_script_structure(self):
        gate = ROOT / "scripts/clang_sexos_gate.py"
        self.assertTrue(gate.is_file(), "missing clang_sexos_gate.py")
        src = gate.read_text()
        ast.parse(src, filename=str(gate))
        for check_name in (
            "clang-version",
            "clang-c11-obj",
            "clang-gas-asm-obj",
            "clang-cxx20-obj",
            "llvm-ar-pack",
            "llvm-ar-table",
        ):
            self.assertIn(check_name, src)

    @unittest.skipUnless(
        all(shutil.which(t) for t in ("clang", "ld.lld", "llvm-nm", "llvm-strip", "llvm-readelf")),
        "cross-link regression needs the LLVM host tools",
    )
    def test_relink_preserves_call_target_and_rejects_immovable_hit(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source, obj = root / "fixture.s", root / "fixture.o"
            raw, output = root / "raw", root / "stripped"
            order_file = root / "order"
            # Default order places a refused triple in the call displacement.
            # Moving the caller past the spacer lets lld resolve the same target.
            # A short alias at the caller's address ends before the displacement.
            source.write_text(
                r""".macro function name
.section .text.\name,"ax",@progbits
.globl \name
.type \name,@function
\name:
.endm
function entry
.globl a_short_alias
.type a_short_alias,@function
a_short_alias:
.size a_short_alias, 1
call target
ret
.size entry, .-entry
function folded_entry
call target
ret
.size folded_entry, .-folded_entry
function spacer
.fill 0x28ae0e,1,0xcc
.size spacer, .-spacer
function target
ret
.size target, .-target
"""
            )
            subprocess.run(["clang", "-target", "x86_64-linux-gnu", "-c", source, "-o", obj],
                           check=True)

            def build(order):
                args = ["ld.lld", "-pie", "--icf=all", "-e", "entry", obj, "-o", raw]
                if order is not None:
                    args.append(f"--symbol-ordering-file={order}")
                subprocess.run(args, check=True)

            build(None)
            self.assertEqual(len(key_bytes.scan(raw)), 1)
            link_tool(raw, output, "llvm-nm", "llvm-strip", build, order_file)
            self.assertEqual(key_bytes.scan(output), [])
            symbols = subprocess.check_output(["llvm-nm", raw], text=True)
            addresses = {name: int(at, 16) for at, kind, name in
                         (line.split() for line in symbols.splitlines()) if kind == "T"}
            self.assertEqual(addresses["entry"], addresses["folded_entry"])
            self.assertEqual(addresses["entry"], addresses["a_short_alias"])
            [(_, offset, _, start)] = list(key_bytes.ranges(output))
            call = offset + addresses["entry"] - start
            data = output.read_bytes()
            self.assertEqual(data[call], 0xe8)
            displacement = int.from_bytes(data[call + 1:call + 5], "little", signed=True)
            self.assertEqual(addresses["entry"] + 5 + displacement, addresses["target"])

            source.write_text(".text\n.globl entry\n.type entry,@function\n"
                              "entry: .byte 0x0f,0x01,0xef\n.size entry,.-entry\n")
            subprocess.run(["clang", "-target", "x86_64-linux-gnu", "-c", source, "-o", obj],
                           check=True)
            with self.assertRaisesRegex(SystemExit, "unable to find a clean function layout"):
                link_tool(raw, output, "llvm-nm", "llvm-strip", build, order_file)
            self.assertEqual(len(key_bytes.scan(output)), 1)

    def test_built_binaries_if_present_fit_store_and_key_bytes(self):
        llvm_out = Path(os.environ.get("SEXOS_LLVM_OUT_DIR", "/tmp/sexos-llvm-out"))
        for name in ("llvm-ar", "clang"):
            path = llvm_out / "bin" / name
            if not path.is_file():
                continue
            data = path.read_bytes()
            self.assertEqual(data[:4], b"\x7fELF", f"{name} must be ELF")
            self.assertLessEqual(
                len(data),
                64 * 1024 * 1024,
                f"{name} ({len(data)} bytes) exceeds 64 MiB SexOS program limit",
            )
            self.assertEqual(
                key_bytes.scan(str(path)),
                [],
                f"{name} contains refused PKU/XSAVE bytes",
            )


if __name__ == "__main__":
    unittest.main()
