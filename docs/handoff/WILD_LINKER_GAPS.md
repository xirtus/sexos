# `wild` Pure-Rust Linker Compatibility & Gaps for SexOS

- **Evaluated upstream**: [`davidlattimore/wild`](https://github.com/davidlattimore/wild) (MIT OR Apache-2.0)
- **Pinned upstream commit**: `fd9568163e8f1ea1bc2cef62d141faf5c12b08dc` (`0.11.0` + post-release ELF fixes)
- **Host toolchain**: `nightly-2026-07-22` (`rustc 1.99.0-nightly (0e29c21d9 2026-07-21)`)
- **Installer & patch queue**: `scripts/install_wild.sh` + `patches/wild/000{1..4}-*.patch` (`--no-default-features --features fork,zstd`)
- **Self-hosted SexOS guest build**: `scripts/selfbuild/build_wild_sexos.sh` (`wild` compiled as an `x86_64-sex-std.json` static-PIE program over `sex-std`, linked by `wild` itself)

Per SexOS Path B (§B5), every gap encountered in upstream `wild` (`fd956816`) across all four SexOS link groups is documented here with a standalone minimal reproducer and verbatim upstream error output. Instead of working around missing linker features inside `kernel/linker.ld`, `servers/`, or SexOS crate `build.rs` files (or silently falling back to `rust-lld`), `scripts/install_wild.sh` applies three surgical, upstream-ready patches in `patches/wild/` directly to `libwild`.

---

## Summary Truth Table Across All 4 Link Groups

| Group | Target Spec | Representative Crates Tested | Upstream `wild` (`fd956816`) Result | With `patches/wild/*.patch` |
|---|---|---|---|---|
| **1. `no_std` Programs** | `x86_64-sex-app.json` (`-pie`, static) | `fortune`, `threads` (TLS + `__ehdr_start`), `jot`, `abacus`, `files`, `web`, `cpp` | Small/medium apps pass `sex_pdx::program_image::parse` & `key_bytes.py` at `seed=0`; `files` & `web` hit Gap 1 (`--shuffle-sections`); `cpp` hits Gap 2 (`--no-dependent-libraries`) | **100% PASS** (`files` & `web` pass `key_bytes.py` at `SEX_LAYOUT_SEED=1`; `cpp` links cleanly; zero `rust-lld` fallback) |
| **2. `std` Programs** | `x86_64-sex-std.json` (`gnu-lld`, static PIE, `local-exec` TLS) | `stdhello`, `stdnet`, `chello` | Passes `sex_pdx::program_image::parse` & `key_bytes.py` (`PT_TLS` + `__ehdr_start`, 8 MiB `PT_GNU_STACK`, `DT_RELACOUNT`); large binaries subject to Gap 1 | **100% PASS** (ready for PR 2: `SEXOS_WILD_GROUPS=programs,std`) |
| **3. Servers** | `x86_64-sex.json` (`-pie`, softfloat, kernel code model) | `sexbell`, `linen` | Passes `kernel/src/elf.rs` invariants (`ET_DYN`, `min_vaddr = 0`, 4 page-disjoint `PT_LOAD`s, `DT_RELACOUNT` present, `linen.sexfiles100.audit.begin` preserved); retry loop subject to Gap 1 | **100% PASS** (ready for PR 3: `SEXOS_WILD_GROUPS=programs,std,servers`) |
| **4. Kernel** | `x86_64-sex.json` + `-Tkernel/linker.ld` | `sex-kernel` | Fails with Gap 3 (UTF-8 `—` in `kernel/linker.ld:19` comment) and Gap 4 (extra `PT_LOAD` one page below `.text`) | **100% PASS** with unmodified `kernel/linker.ld` (5 program headers matching `rust-lld`: `LOAD` `.text` @ `0xffffffff80200000`, `.rodata`, `.data`+`.bss`, `GNU_EH_FRAME`, `GNU_STACK`; Limine request markers intact; ready for PR 4) |

---

## Gap 1: Unrecognized `--shuffle-sections=<section-glob>=<seed>`

### Where SexOS uses it
SexOS refuses any program or service executable segment containing the raw byte sequences for `WRPKRU` (`0f 01 ef`), `XRSTOR` (`0f ae /5`), or `XRSTORS` (`0f c7 /3`) at any offset (`scripts/key_bytes.py` and `sex_pdx::program_code`). Because a 32-bit relative `callq` displacement in multi-megabyte `.text` can contain those 3 bytes by chance — for example, under `wild` at `seed=0`:
- `apps/files` (`0x220b0c`): `e8 0f 01 ef ff` (`callq 0x110c20`, displacement `-0x10fef1` holds `0f 01 ef`)
- `apps/web` (`0x85a32c`): `e8 0f c7 18 00` (`callq 0x9e6a40`, displacement `+0x18c70f` holds `0f c7 18`)

When `key_bytes.py` detects a match, `scripts/sexos_build_trace.sh` increments `SEX_LAYOUT_SEED=1..64` and re-links with `lld`'s seeded section shuffle:
```text
--shuffle-sections=.rodata*=<seed>
--shuffle-sections=.text*=<seed>
```

### Upstream root cause
`libwild/src/args/elf.rs` implements `--sort-section=name` and `--sort-section=alignment`, but does not recognize `--shuffle-sections=<glob>=<seed>`.

### Minimal reproducer (unpatched `wild` @ `fd956816`)
```sh
cat > min.s <<'EOF'
.globl _start
.section .text.a,"ax",@progbits
_start:
    call helper
    ud2
.section .text.b,"ax",@progbits
helper:
    ret
.section .rodata.msg,"a",@progbits
.asciz "hello"
EOF

clang --target=x86_64-unknown-none-elf -c min.s -o min.o
wild -flavor gnu -m elf_x86_64 -pie min.o -o min.elf \
  '--shuffle-sections=.rodata*=1' \
  '--shuffle-sections=.text*=1'
```

### Verbatim upstream `wild` output
```text
wild: error: unrecognized option(s): --shuffle-sections=.rodata*=1, --shuffle-sections=.text*=1
```

### Upstream-ready patch
[`patches/wild/0002-shuffle-sections.patch`](../../patches/wild/0002-shuffle-sections.patch) parses `--shuffle-sections=<glob>=<seed>` (last matching glob wins, matching `ld.lld`), marks matching regular sections as `SectionSlot::Sorted`, and orders them deterministically per `PartId` via SplitMix64 over `(seed, file_id, section_index, section_name)`. Both `apps/files` and `apps/web` pass `key_bytes.py` at `SEX_LAYOUT_SEED=1`.

### Native link policy
The native `wild` built by `scripts/selfbuild/build_wild_sexos.sh` now checks each
output ELF's executable `PT_LOAD` segments with the same three-byte rule as
`sex_pdx::program_code::refused`. It streams those segments in 64 KiB chunks,
including triples spanning chunks. If the default layout contains a refused
triple, it re-runs `libwild` in-process with deterministic `.rodata*` and
`.text*` section shuffle seeds 1 through 256. A link error, malformed ELF, or
exhausted search fails the link and removes the output; Cargo cannot consume
the last refused candidate. Relocatable objects (`ET_REL`) are left for their
final executable link. The scanner and entry point live in
`scripts/selfbuild/wild_safe_elf.rs` and `wild_native_main.rs`.

---

## Gap 2: Unrecognized `--no-dependent-libraries`

### Where SexOS uses it
When `target/libcxx/lib/libc++.a` is present (built by `scripts/build_libcxx.sh` in CI), `apps/cpp/build.rs:42` passes:
```rust
println!("cargo:rustc-link-arg=--no-dependent-libraries");
```
so the linker ignores embedded `SHT_LLVM_DEPENDENT_LIBRARIES` (`.deplibs` pragmas asking for `-lpthread` and `-lc`, which `sex-libc` already provides).

### Upstream root cause
`wild` never auto-links `SHT_LLVM_DEPENDENT_LIBRARIES` sections, so `--no-dependent-libraries` is already `wild`'s default behavior, but `libwild/src/args/elf.rs` omits `"no-dependent-libraries"` from `DEFAULT_FLAGS`.

### Minimal reproducer (unpatched `wild` @ `fd956816`)
```sh
printf '.globl _start\n_start:\n  ud2\n' | clang --target=x86_64-unknown-none-elf -x assembler -c - -o min.o
wild -flavor gnu -m elf_x86_64 -pie min.o -o min.elf --no-dependent-libraries
```

### Verbatim upstream `wild` output
```text
wild: error: unrecognized option(s): --no-dependent-libraries
```

### Upstream-ready patch
[`patches/wild/0001-no-dependent-libraries.patch`](../../patches/wild/0001-no-dependent-libraries.patch) adds `"no-dependent-libraries"` to `DEFAULT_FLAGS` in `libwild/src/args/elf.rs`.

---

## Gap 3: Non-ASCII UTF-8 Characters in Linker Script Comments (`kernel/linker.ld`)

### Where SexOS uses it
`sex-kernel` links with `-C link-arg=-Tkernel/linker.ld`. Line 19 of `kernel/linker.ld` contains a UTF-8 em-dash (`—`, bytes `e2 80 94`) inside a standard `/* ... */` comment:
```ld
/* Limine 7.x request table must be in one RW segment — no page-permission splits */
```

### Upstream root cause
`libwild/src/file_kind.rs:64` (`FileKind::identify_bytes`) only checks `bytes.is_ascii()` when classifying text linker scripts. Any valid UTF-8 byte `>= 0x80` in a comment causes `bytes.is_ascii()` to return `false`, failing with the first 4 bytes of `ENTRY(_start)` (`[45, 4e, 54, 52]`).

### Minimal reproducer (unpatched `wild` @ `fd956816`)
```sh
printf '.globl _start\n_start:\n  ud2\n' | clang --target=x86_64-unknown-none-elf -x assembler -c - -o min.o
cat > utf8_comment.ld <<'EOF'
ENTRY(_start)
KERNEL_LMA = 0xffffffff80000000;
SECTIONS {
    . = KERNEL_LMA + 0x200000;
    .text : ALIGN(4K) { *(.text .text.*) }
    .data : ALIGN(4K) {
        /* Limine 7.x request table must be in one RW segment — no page-permission splits */
        *(.data .data.*)
    }
}
EOF
wild -flavor gnu -m elf_x86_64 -Tutf8_comment.ld min.o -o min_k.elf
```

### Verbatim upstream `wild` output
```text
wild: error: Failed to identify /path/to/utf8_comment.ld
  Caused by:
    Couldn't identify file type starting with [45, 4e, 54, 52]
```

### Upstream-ready patch
[`patches/wild/0003-linker-script-utf8-and-kernel.patch`](../../patches/wild/0003-linker-script-utf8-and-kernel.patch) teaches `FileKind::identify_bytes` to classify NUL-free valid UTF-8 inputs (`!bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()`) as `FileKind::Text` after binary magic checks.

---

## Gap 4: Extra `PT_LOAD` + `PT_PHDR` Mapped Below Unpadded `SECTIONS` Base Address

### Where SexOS uses it
`kernel/linker.ld` sets `. = KERNEL_LMA + 0x200000;` (`0xffffffff80200000`) without `PHDRS` or `SIZEOF_HEADERS`. Under `rust-lld`, the first `PT_LOAD` begins at `.text` (`0xffffffff80200000`, file offset `0x1000`) with no `PT_PHDR` or pre-`.text` `PT_LOAD`.

### Upstream root cause
Upstream `libwild/src/elf.rs` (`Elf::should_map_file_header`, added in `eb01bdb0`) suppresses mapped file/program headers when `has_sections && has_memory_regions`, but still maps `FILE_HEADER` + `PROGRAM_HEADERS` into a read-only `PT_LOAD` one 4 KiB page below `.text` (`0xffffffff801ff000`) when a `SECTIONS` script sets an explicit base address `. = ...` without `MEMORY` or `SIZEOF_HEADERS`:

```sh
sed 's/—/--/g' utf8_comment.ld > ascii_comment.ld
wild -flavor gnu -m elf_x86_64 -Tascii_comment.ld min.o -o min_k_ascii.elf
llvm-readelf -l -W min_k_ascii.elf
```
```text
Program Headers:
  Type           Offset   VirtAddr           PhysAddr           FileSiz  MemSiz   Flg Align
  PHDR           0x000040 0xffffffff801ff040 0xffffffff801ff040 0x0000e0 0x0000e0 R   0x8
  LOAD           0x000000 0xffffffff801ff000 0xffffffff801ff000 0x000120 0x000120 R   0x1000
  LOAD           0x001000 0xffffffff80200000 0xffffffff80200000 0x000008 0x000008 R E 0x1000
  GNU_STACK      0x000000 0x0000000000000000 0x0000000000000000 0x000000 0x000000 RW  0x10
```

### Upstream-ready patch
[`patches/wild/0003-linker-script-utf8-and-kernel.patch`](../../patches/wild/0003-linker-script-utf8-and-kernel.patch) records `has_unpadded_base_address` on `ProcessedLinkerScript` when `SECTIONS` starts with `. = <expr>` and `<expr>` does not reference `SIZEOF_HEADERS`, extending `Elf::should_map_file_header` so `sex-kernel`'s 5 program headers match `rust-lld`.

---

## Gap 5: Host-Architecture Default Emulation When `-m` Is Omitted (`ld.lld` Flavor)

### Where SexOS uses it
`x86_64-sex.json` and `x86_64-sex-app.json` use `"linker-flavor": "ld.lld"`, where `rustc` omits `-m elf_x86_64` because `ld.lld` infers `EM_X86_64` from the first input `.o` file.

### Upstream root cause & reproducer (on `aarch64` host)
`libwild/src/args/elf.rs:497` (`default_emulation()`) defaults to `#[cfg(target_arch = "...")]` when neither `-m` nor `LDEMULATION` is set:
```sh
printf '.globl _start\n_start:\n  ud2\n' | clang --target=x86_64-unknown-none-elf -x assembler -c - -o min.o
wild -flavor gnu -pie min.o -o min.elf
```
```text
wild: error: Failed to parse object file `/path/to/min.o`
  Caused by:
    `/path/to/min.o` has incompatible architecture: x86_64, expecting aarch64
```
Handled cleanly in `scripts/install_wild.sh`'s `target/wild/bin/ld.wild` launcher (`LDEMULATION="${LDEMULATION:-elf_x86_64}"` + `argv[0]` stem `ld`).

---

## Gap 6: `target_os = "hermit"` Host Facade When Compiling `wild` Itself for SexOS (`x86_64-sex-std.json`)

### Where SexOS uses it
`x86_64-sex-std.json` sets `"os": "hermit"`. All 80+ dependency crates of `wild` (`--no-default-features`, pure single-process Rust using `zlib-rs`) compile out of the box for `x86_64-sex-std.json`, except `libwild/src/host/mod.rs`'s `cfg_select!` block, which only enumerates `windows`, `target_os = "wasi"`, `linux`/`android`, `macos`, `illumos`, and `unix`.

### Upstream-ready patch
[`patches/wild/0004-hermit-sexos-host-tree.patch`](../../patches/wild/0004-hermit-sexos-host-tree.patch) routes `target_os = "hermit"` to `libwild`'s portable pure-`std` `wasi` host facade (`Vec<u8>` file reads, `no_fork`, `UnsupportedCounterList`), enabling `scripts/selfbuild/build_wild_sexos.sh` to compile and self-link `wild` as a native SexOS static-PIE ELF binary.

The native build uses `-C opt-level=z`. At the ordinary release optimization level,
`sha2::sha256::soft::unroll::compress` contains an instruction boundary with the
literal bytes `0f 01 ef` (`rol $0xf, %r10d` followed by `add %ebp, %edi`).
Section shuffling moves this sequence but cannot remove it. The smaller codegen
setting removes the fixed sequence; the resulting stripped 6.8 MiB ELF passed
`scripts/key_bytes.py` at seed 0, with no ELF `NEEDED` entries. A SexOS QEMU run
remains to be proved.
