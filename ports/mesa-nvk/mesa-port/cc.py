#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Clang profile for Mesa's target C/C++ executable link probes."""
import os
import sys
from pathlib import Path

compiler, archive, sdk, *flags = sys.argv[1:]
command = [compiler, "--target=x86_64-unknown-none-elf"]
# Rust supplies its own executable entry and passes -nostdlib. Leave all
# standalone compiler queries, object compilation and native libraries alone.
skip = {"-c", "-E", "-S", "-fsyntax-only", "--version", "-dumpmachine",
        "-shared", "-r", "-nostdlib", "-print-search-dirs"}
link = "-o" in flags and not skip.intersection(flags)
command.extend(flags)
if link:
    command += ["-fuse-ld=lld", "-nostdlib", "-Wl,-pie,--no-dynamic-linker",
                "-Wl,--gc-sections,-e,_start,--wrap=main,-z,defs"]
    if compiler.endswith("++"):
        libs = Path(sdk) / "libcxx/lib"
        command += [str(libs / "libc++.a"), str(libs / "libc++abi.a")]
    command.append(archive)
os.execv(compiler, command)
