# LLVM and Clang for SexOS (Path B7)

`build_llvm_sexos.sh` builds the Rust toolchain's LLVM revision for the native
`x86_64-sex-std` host. It uses X86 target code only and links `llvm-ar` and
`clang` into separate static PIE programs. The LLVM/Clang source is fetched to
`/tmp/sexos-llvm-work` by default. Build products go to
`/tmp/sexos-llvm-out`; neither tree belongs in Git.

```sh
bash scripts/selfbuild/build_llvm_sexos.sh --tools llvm-ar
bash scripts/selfbuild/build_llvm_sexos.sh --tools clang
bash scripts/selfbuild/build_llvm_sexos.sh --tools clangprobe
```

Use `SEXOS_LLVM_WORK_DIR` and `SEXOS_LLVM_OUT_DIR` for other external locations.
The script checks the source revision and applies
`patches/llvm-sexos/0001-sexos-inprocess-and-unix.patch`. A changed source pin
needs a fresh work directory. `--clean-work` deletes intermediate CMake build
directories *after* a successful build; it does not reset the source checkout.

The host build needs LLVM Clang, CMake, Ninja, and a musl header sysroot.
Its assembly compiler must produce x86_64 ELF objects. Linking a Mac object
inside an archive can appear to succeed with an ignored-member warning, so
the script sets `CMAKE_ASM_FLAGS` explicitly to the SexOS target flags.

Each output is stripped, checked against the 64 MiB program-store limit, and
scanned by `scripts/key_bytes.py`. The QEMU proof is
`scripts/clang_sexos_gate.py`, after building an image and installing the
three programs. Passing a host compile alone does not establish that Clang
runs on SexOS or that the whole image can be built there.
