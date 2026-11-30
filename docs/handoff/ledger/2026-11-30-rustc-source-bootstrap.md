# B3: pinned rustc source bootstrap groundwork

Scope: pinned source preparation, static compiler build, and current-image
native compiler runtime proofs. The work is still short of a self-hosting
toolchain or a runnable linked application.

## Change

- `scripts/selfbuild/build_rustc.sh` verifies the active nightly's commit hash,
  downloads the matching official Rust source archive, checks its SHA-256, applies
  the existing SexOS std overlay and any small patches in `patches/rustc-sexos/`,
  then configures a stage 2 `x86_64-sex-std` compiler with Cranelift as the only
  requested codegen backend.
- `docs/handoff/RUSTC_ON_SEXOS_STUBS.md` records the missing interfaces and the
  static-link obstacle. It is the handoff to B1, B2 and the next B3 slice.
- `patches/rustc-sexos/0001-static-cranelift-host.patch` is a candidate for
  static linking: it adds rlib outputs for the driver and Cranelift, links
  Cranelift into the SexOS driver, and leaves upstream dylibs available to
  bootstrap. The pinned Rust `Cargo.lock` records the added dependency graph.

## Proof

- On an arm64 Mac with the repository's `nightly-2026-07-22`, the official
  `rustc-nightly-src.tar.xz` matched SHA-256
  `2a9f2c6ecc9a00ac1abd7f17ba666bf9816f792f74ef77f99da3cc8c2abea45b`.
- `bash scripts/selfbuild/build_rustc.sh --dry-run --work-dir /tmp/sexos-b3-work`
  succeeded and printed the native stage 1, SexOS stage 1 std, and SexOS host
  stage 2 compiler/Cranelift build graph.
- `bash -n scripts/selfbuild/build_rustc.sh` and `git diff --check` passed.
- The candidate patch applies and reverse-checks against the verified source.
  `cargo metadata --locked` resolves 678 packages, and the patched source's
  stage 2 bootstrap dry run still passes. These checks do not compile rustc.
- A full arm64 Mac build reached the SexOS compiler crates. Native stage 1 and
  stage 2 compilers and the SexOS stage 1 std built. Small pinned-source patches
  advanced through vendored `memmap2` stub signatures, the `target-lexicon`
  project target name, Hermit `ctrlc`, and static sysroot DLL lookup. Each was
  followed by another incremental build. The latest first error is
  `compiler/rustc_metadata/src/host_dylib.rs`: `libloading::Library` is
  configured out for the Hermit target. The compiler has **not** linked.
- The B2 loader and memory-map shims are wired into the pinned compiler source
  through Hermit-only aliased Cargo dependencies. Native bootstrap uses upstream
  `libloading` and `memmap2`. The temporary proc-macro no-loader fallback is
  removed. A global `[patch.crates-io]` fails because it also redirects the
  shims' own upstream fallback dependencies; the scoped aliases resolve.
- With the source archive's vendor replacement disabled, `cargo metadata
  --locked` resolves 707 packages on the patched source, including both host
  upstream crates and SexOS shim crates. The pinned vendor snapshot lacks `talc`,
  so this bootstrap currently uses crates.io. The SexOS std filesystem overlay
  is also applied to this compiler source.
- The first cold build with registry access reached the SexOS compiler host,
  then unpatched registry `target-lexicon v0.13.4` panicked at `Invalid target
  name: 'x86_64-sex-std'`. Patch `0007` selects the two already patched pinned
  vendor crates (`target-lexicon` and `memmap2 0.2`) through Cargo's path patch
  mechanism. The incremental cross-build is being repeated after that fix.
- The next SexOS host failure was E0463 in static `rustc_codegen_cranelift`:
  `rustc_middle` and 13 other compiler crates were unavailable to its ordinary
  Cargo dependency build. Bootstrap normally gives these to the backend dylib
  implicitly. Patch `0008` declares them as Hermit-only path dependencies;
  locked metadata resolves and the build is being repeated incrementally.
- With those dependencies available, the static Cranelift crate reached
  `Symbol::intern("x87")` and failed under inherited
  `-D rustc::symbol-intern-string-literal`. Patch `0009` locally allows that
  upstream call on Hermit; the build is being repeated incrementally.
- Patch `0009` compiled through static Cranelift and driver. The final
  `rustc-main` link then invoked macOS `cc` with GNU LLD flags (`-flavor gnu`,
  `--as-needed`) and failed. The pinned nightly's `rust-lld` cannot load
  `libLLVM.dylib` on this Mac, while bootstrap's downloaded CI LLVM `lld`
  runs. The build script now sets that CI `lld` as the explicit SexOS host
  linker. Its first link rejected bootstrap's C-wrapper `-Wl,` compression
  flag. The script now disables compressed debuginfo in bootstrap's `[rust]`
  section, and the incremental build is being repeated.
- Direct LLD then found `memcpy`/`memset`/`memmove`/`memcmp`/`strlen`/`bcmp`,
  `rust_psm_*`, and blake3 SIMD symbols undefined. macOS `ar` had produced
  empty archives from x86_64 ELF objects. The build script now configures
  bootstrap's CI LLVM `llvm-ar` for SexOS, which produced populated psm and
  compiler-rt archives; `rust_psm_*` disappeared from the next link failure.
  `compiler-builtins-mem` remains disabled for a std target in upstream
  bootstrap, and blake3's generated SIMD archive remained empty. Patches
  `0010` and `0011` enable the memory builtins only for SexOS std and select
  pure Rust blake3 hashing for the first compiler ELF.
- The next cross-build got past that link preparation but stopped in
  `rustc_lexer`'s Unicode version assertion: an independent bootstrap Cargo
  resolution selected `unicode-properties 0.1.5` (Unicode 18), while
  `unicode-ident` remained Unicode 17. The archive lock uses properties
  `0.1.4`. Patch `0012` exact-pins that compatible version in the lexer
  manifest; the incremental build is running.
- The next build linked `rustc-main` as a static PIE ELF. Stripping it reduced
  it to 65,040,104 bytes, below the 64 MiB per-program limit; ELF inspection
  found no `PT_INTERP` or `DT_NEEDED`. The later stage 2 codegen step uses a
  separate Cranelift Cargo workspace, so its unpatched `target-lexicon` and
  Unicode 18 width/normalization crates failed. Patches `0013` and `0014`
  select the patched vendor crate and exact Unicode 17 versions there.
- A current-image QEMU launch of the stripped `rustc-main` was rejected before
  execution: `[app.program.rejected] ... reason=key_instruction page=4434
  offset=0xa8500d`. The four refused byte triples in the executable segment
  are inside RIP-relative displacements/call immediates, not the instructions
  themselves. `scripts/selfbuild/rustc_link.py` now searches deterministic LLD
  section layouts and accepts only an ELF that passes the existing
  `scripts/key_bytes.py` scanner. The final link recorded safe shuffle seed 50
  and verified the raw ELF hash before stripping.
- After the separate Cranelift workspace compiled, bootstrap's assembly step
  panicked `no dylibs built for codegen backend?`. The SexOS target deliberately
  drops dylib output, while `rustc_driver_impl` already contains Cranelift.
  Patch `0015` skips external backend installation only for the SexOS host.
- With `0015` and the deterministic link wrapper, the full pinned-source stage
  2 build completed. Its stripped output is `/tmp/sexos-b3-final/rustc`,
  65,058,952 bytes, below the 64 MiB program limit. `llvm-readelf` found no
  `PT_INTERP` or `DT_NEEDED`; `rustc_link.py --check` found no forbidden code
  bytes. The runtime image at `path-b-runtime-image/sexos-v1.0.0.iso` loaded
  that exact ELF (`target=42`, `bytes=65058952`) and `run rustc --verbose
  --version` exited 0. Guest output gave host `x86_64-sex-std`, commit
  `0e29c21d93abc9bdc330182be1fbd33cfd5fee68`, release `1.99.0-nightly`,
  and `Cranelift version: 0.132.0`. The serial proof is
  `/tmp/sexos-b3-qemu-version-safe/rustc-version-serial.log`.
- `scripts/selfbuild/rustc_version_gate.py` repeated that current-image gate
  and wrote `/tmp/sexos-b3-qemu-version-script/result.json`: stripped ELF
  SHA-256 `a8058a5f400f11509461c075380b98b120937cf7cc458e0091b82fc12a8b0b1b`,
  target/task 42, exit status 0. An incremental rebuild preserved the safe
  seed and size but changed the stripped hash, so each rebuilt artifact needs
  its own runtime proof.
- Cargo's first native `rustc --print=sysroot` child exposed a separate runtime
  blocker: `rustc_session::filesearch::default_sysroot` panicked with
  `current_dll_path is not supported on WASI` (B6 combined-gate serial at
  `/tmp/sexos-b6-current-combined2/cargo-sexos-serial.log`). Hermit has no
  driver DLL path, and std's `current_exe` is unsupported. Patch `0016`
  chooses `SEXOS_RUSTC_SYSROOT` or `/sysroot` inside rustc's private Files
  folder. The global guest path is `/data/rustc/sysroot` when staged by
  Spindle. The first version of this patch used the global path and could not
  find its target spec; the corrected patch dry-applies to the official source.
- With that path fixed, `--print=sysroot` reached std's unsupported
  `split_paths`, because rustc searches custom host targets and PATH. The
  Hermit std paths overlay now implements Unix-style colon split/join and the
  B3 source preparation reexports them. Patch `0017` allows only the installed
  `x86_64-sex-std` host spec under the sysroot to load before `-Z` parsing;
  arbitrary CLI JSON targets still require `-Zunstable-options`.
- The guest `no_std` fixture now stages the host spec at
  `/data/rustc/sysroot/lib/rustlib/x86_64-sex-std/target.json`, plus matching
  `core` and `compiler_builtins` rlibs and full `.rmeta` sidecars. The rlibs
  alone contain only metadata stubs. On the current image, the pre-correction
  default-path ELF ran `rustc --sysroot /sysroot --print=sysroot` successfully,
  then compiled `#![no_std]` source with static Cranelift to `/hello.o` using
  explicit `--sysroot /sysroot`, exit 0. The guest proof is
  `/tmp/sexos-b3-qemu-no-std-9/result.json`. Read-only SexFS extraction from
  that disk found `/data/rustc/hello.o`: 1,096 bytes, ELF64 x86-64 REL,
  SHA-256 `ed88c5b4a2ddb00b9e66edb3655bdf95191da1ecb49862a5f36dd47752c7b9eb`,
  with global text symbol `answer`.
- CI LLVM LLD linked that extracted object on the host into a 2,056-byte PIE
  with no `PT_INTERP`, `DT_NEEDED`, or forbidden executable bytes. Its entry
  is `answer`, which returns and has no SexOS process-exit path; this is a
  link smoke, not a runnable app gate or an in-process guest link.
- The corrected default-path build completed from the pinned source with safe
  LLD shuffle seed 16. Its stripped ELF is 65,132,888 bytes, 1,975,976 bytes
  below the 67,108,864-byte per-file limit. The physical store has
  66,059,776 bytes after its directory, leaving 926,888 bytes for this ELF;
  `install_program.fits([("rustc", image)])` is the effective layout check.
  Its SHA-256 is
  `a8bad7eb9ca543e13344f30c5f31b5745ef26c87aa461eba37400cbcab3af2fb`,
  with no `PT_INTERP`, `DT_NEEDED`, or forbidden executable bytes. On the
  current image, `scripts/selfbuild/rustc_no_std_gate.py` staged the matching
  target spec and rlib/rmeta files, then ran `rustc --print=sysroot` without
  `-Z` or `--sysroot`; it printed `/sysroot` and exited 0. The same ELF
  compiled `/hello.rs` to `/hello.o` without those flags, target/task 43,
  exit 0. Spindle `sum` reported 1,096 bytes and FNV `b98325f8ec035ccb`;
  read-only extraction from that exact disk again found an ELF64 x86-64 REL
  object with text symbol `answer` and SHA-256
  `ed88c5b4a2ddb00b9e66edb3655bdf95191da1ecb49862a5f36dd47752c7b9eb`.
  The guest receipt is
  [`../proofs/b3-rustc/no-std-result.json`](../proofs/b3-rustc/no-std-result.json)
  (captured from `/tmp/sexos-b3-qemu-no-std-10/result.json`). An earlier
  version-only run used a different 65,058,952-byte ELF; its distinct hash and
  output are retained in
  [`../proofs/b3-rustc/version-result.json`](../proofs/b3-rustc/version-result.json).
  Neither receipt alone proves a Linux hosted build, which the optional manual
  `native-rustc` CI job is intended to check.

## Remaining gate

The static compiler now links, passes the current-image version gate, and
compiles a `no_std` object using its default private sysroot. A separate B6
combined gate used this corrected ELF and five-file sysroot to pass native
Cargo offline metadata with rustc child probes. A linked/runnable
`x86_64-sex-app` program and proc-macro fixture remain unproven. Proc macros
also need a separate host target with `dynamic-linking = true`,
`global-dynamic` TLS, and shared-object linking; the current
`x86_64-sex-std.json` target uses local-exec TLS. No kernel or server files
were edited by B3.
