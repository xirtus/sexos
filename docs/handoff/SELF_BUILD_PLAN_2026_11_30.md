# SexOS builds itself on the x17 (plan, 2026-11-30)

Asked by Andreas (2026-11-30): SexOS should build its own image on the x17, so a build does
not wait for the GitHub queue or need a Linux container on the Mac. Wanted as early as test
56/57.

## 1. What the image build needs today

`scripts/entrypoint_build.sh` is a Linux-hosted build: bash, python3, ripgrep, `sha256sum`,
cargo and rustc (the pinned nightly with `rust-src`, `-Z build-std` for `x86_64-sex`,
`x86_64-sex-app` and `x86_64-sex-std`), a host C toolchain (build scripts, proc macros, C
inside `ring`, FFmpeg, CPython, V8), Limine, xorriso and mtools. A warm full build writes
about 6.5 GB under `target/` and takes 11 minutes on four cores; cold about 30.

## 2. Two paths

| | A. Build inside Crossdress Linux | B. Native toolchain on SexOS |
| --- | --- | --- |
| How | The Linux build as it is, run in a real Linux guest in a Drag VM on the x17 (`crates/drag-vmm`, PR #913). | rustc, cargo and LLVM as SexOS programs on `x86_64-sex-std`; the shell and Python parts of the build redone in Rust. |
| Needs | VM speed and size (L2 to L4 of `CROSSDRESS_LINUX_VM_PLAN_2026_11_29.md`), a way to hand files in and out. | rustc's needs from std: spawning processes with pipes, loading proc macros (`dlopen` of a dylib, or proc macros as Wasm), `rename`/`fsync`/`set_len` (refused today), memory maps, many threads; LLVM is millions of lines of C++ (the C++ runtime exists for V8); a linker (lld, also C++). |
| First result | Days. | Weeks to months. |
| End state | Linux stays a tool inside a VM. Honest "builds on the x17", not "builds on SexOS alone". | SexOS needs nothing else. This is the real self-hosting. |

Decision: A first, staged below, because it gives working builds on the x17 this week and
every stage is useful for Crossdress Linux anyway. B starts once A3 works, in the order
that pays early: cargo and rustc with the Cranelift backend (pure Rust, no LLVM) for debug
builds of programs, then LLVM for release builds.

## 3. Stages of path A

Each stage: one PR, one ledger file, an x17 receipt over the tether.

| Stage | Delivers | Needs | Gate / receipt |
| --- | --- | --- | --- |
| **A1** (this PR) | "Compiled on the x17": `scripts/selfbuild/make_guest.sh PACKAGE OUT` makes a Linux guest (Ubuntu's stock kernel; an initramfs with BusyBox, glibc, the linker, the pinned Rust toolchain with `rust-src`, and the source bundle of one program with its crates.io sources). In a Drag VM it builds the program with the image build's own cargo command, no network, and writes the ELF to the VM's disk file, which SexOS then runs. | Only L1 (#913, in test 56). One vCPU, 2 GB. | CI `selfbuild-guest`: the guest builds `fortune` under plain QEMU and the result passes `key_bytes.py`. x17: the `selfbuild:` lines on `[drag.serial]`, then the built program runs. |
| **A2** | Build any one program or service from the live tree: toolchain on a read-only disk image instead of the initramfs (no 770 MiB unpack, RAM left for rustc), a second writable disk as the persistent `target/` (warm rebuilds), the source handed in as a small bundle per build. `selfbuild NAME` in Qlue wraps it and puts the result in `/bin/NAME`. | Two virtio-blk devices in `drag` (userspace only), `mem` above 2 GB. | x17: change one line of a program on the x17, rebuild in under a minute, run it. |
| **A3** | The whole image: `scripts/entrypoint_build.sh` in the guest with clang, Limine, xorriso; output is the signed update image, handed to the updater for the other slot. | L2 (speed), L3 (several vCPUs), L4 (network for crates and git, or a full vendor disk), an 8 GB+ build disk. | x17: a full image built on the x17 boots on the x17. Time target: within 1.5x of the Mac's Linux container. |
| **A4** | Comfort: Home sharing (L5) so the guest builds the checkout in `/Home` directly, `git` on SexOS or in the guest, build progress in a Spindle pane. | L5. | - |

Kernel lines: A1 and A2 add none. A3 depends on the Crossdress Linux stages, which carry
their own budget rows.

## 4. Risks

- Drag's virtio-blk has only met the in-tree test guest, not Linux's driver. If the disk
  fails, A1 still proves the compile (size and SHA-256 on the serial line) but cannot run
  the result; the fix is in `crates/drag-vmm` (userspace).
- Ubuntu's kernel is a second guest kernel beside Alpine's (which has virtio-blk only as a
  module). It is larger and probes more; if it does not boot in Drag, A1 falls back to
  Alpine's kernel plus its `virtio_blk.ko` in the initramfs.
- One vCPU with a full VMCS load per entry (before L2) is slow on I/O exits; rustc is
  CPU-bound, so A1 should be near native, to be measured on the x17.
- The initramfs is 185 MB and the kernel wants it and its unpacked 770 MiB in RAM at once:
  `mem=2048` is the least that works. A2 removes this.

## 5. Path B in parallel (Andreas, 2026-11-30: fan it out now)

B is cut so the pieces do not wait on each other. Each is useful alone.

| Piece | Delivers | Who | Proof |
| --- | --- | --- | --- |
| **B1 std for a compiler** | What cargo and rustc ask of `std` that `x86_64-sex-std` refuses or lacks today: `rename`, `fsync`, `set_len`, file times (cargo's freshness check), file locks, child-to-child pipes and inherited stdio (cargo runs rustc runs the linker), memory maps of files (read-only is enough), program memory in the gigabytes, 16+ threads. | Claude thread (sex-std, sex-libc, Files) | A std test program in `program_std_gate.py` per item. |
| **B2 loading code at run time** | `dlopen`/`dlsym` for std programs: an in-process loader for position-independent ELF shared objects, W^X under the PKU rules already approved for the JIT. rustc needs it for proc macros; CPython extensions and plugins gain from it too. | Claude thread (same as B1 or its own) | A program loads a `.so` built for `x86_64-sex-std` and calls into it. |
| **B3 rustc on SexOS** | rustc built with `x86_64-sex-std` as its host: patch set on the pinned nightly, statically linked driver, Cranelift backend first (pure Rust, no LLVM), then `rustc hello.rs` on SexOS gives a program that runs. Proc macros once B2 lands. | Codex (Sol, Astra) from 2026-11-30; brief `plans/self-build/PATH_B_BRIEF.md` in project files | QEMU gate: compile and run hello on SexOS; then `fortune` with its proc-macro dependencies. |
| **B4 one build program** | `tools/sexbuild`: the image build's bash, Python, ripgrep, sha256sum, xorriso, mtools and Limine-install steps as one std-only Rust program. Runs on Linux and macOS today (so the Mac needs no Linux container), and on SexOS later. Must produce the same image as `scripts/entrypoint_build.sh`. | Codex, then Gemini when back (host-testable, no kernel or servers) | CI: both builders, then compare every file in the image and the ISO's boot records. |
| **B5 a Rust linker** | The image linked by a pure-Rust linker (`wild`) instead of `rust-lld`, so the toolchain on SexOS needs no C++ for linking: kernel (linker script), servers, programs (`-pie`), std programs. Where `wild` lacks a feature, write up the gap. | Gemini or Codex | CI boot and program gates green with the linker swapped. |
| **B6 cargo on SexOS** | cargo as a std program without libgit2 and libcurl: sparse registry over our TLS, vendored builds first. After B1. | Codex | `cargo build --offline` of `fortune` on SexOS. |
| **B7 LLVM and clang on SexOS** | Release-quality code and the C parts (ring, FFmpeg, CPython, V8). Uses the C++ runtime V8 already needs. After B3. | later | The image built natively. |

Honest order of results: B4 and B5 can land this week (they are host-side). B3 with
Cranelift compiling a real program on SexOS is the first "native" milestone, a week or two
out and the riskiest piece. The whole image built with no Linux anywhere needs B7.
