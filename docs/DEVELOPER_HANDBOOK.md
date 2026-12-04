# Self-Hosting SexOS 1.0 GA Developer Handbook

This handbook is the practical engineering guide for building, running, debugging, packaging, verifying, and contributing to **SexOS 1.0 GA** — a `#![no_std]` Rust Single-Address-Space Operating System (SASOS) microkernel with PKU/PCID protection organs, capability-gated PDX IPC, and a complete self-hosting developer loop.

---

## 1. Building SexOS Across Custom Targets

SexOS compiles without host libc or POSIX runtime assumptions using three checked-in bare-metal Rust target specifications at the repository root.

### 1.1 Custom Target Specifications

| Target Spec | Architecture & ABI | Linker & Code Model | CPU Features & Safety | Primary Use |
|---|---|---|---|---|
| `x86_64-sex.json` | `x86_64-unknown-none`, `rustc-abi: "softfloat"` | `rust-lld` (`ld.lld`), `static`, `kernel` | `-mmx,-sse,-sse2,+soft-float`, `disable-redzone: true`, `panic: abort` | Microkernel (`kernel/`) and soft-float ring-0/core components |
| `x86_64-sex-app.json` | `x86_64-unknown-none`, hardware SSE2 | `rust-lld` (`ld.lld`), `static`, `kernel` | `-mmx,+sse,+sse2`, `disable-redzone: true`, inline `stack-probes`, `panic: abort` | Ring-3 servers (`servers/*`) and userspace apps (`apps/*`) |
| `aarch64-sex.json` | `aarch64-unknown-none`, `abi: "softfloat"`, `max-atomic-width: 128` | `rust-lld` (`gnu-lld`), `static`, `small` | `+strict-align,-neon,-fp-armv8`, `disable-redzone: true`, `panic: abort` | ARM64 bare-metal & QEMU `virt` bring-up (see `docs/AARCH64_BRINGUP.md`) |

### 1.2 Target Verification & Build Commands

Validate the custom target specs with the workspace nightly toolchain:

```sh
# Validate JSON syntax and rustc target resolution
python3 -m json.tool x86_64-sex.json > /dev/null
python3 -m json.tool x86_64-sex-app.json > /dev/null
python3 -m json.tool aarch64-sex.json > /dev/null

rustc --print cfg --target ./x86_64-sex.json -Z unstable-options
rustc --print cfg --target ./x86_64-sex-app.json -Z unstable-options
rustc --print cfg --target ./aarch64-sex.json -Z unstable-options
```

Build the kernel, servers, or userspace binaries with `-Z build-std`:

```sh
# Kernel (x86_64 soft-float)
cargo +nightly build --release \
  --manifest-path kernel/Cargo.toml \
  --target ./x86_64-sex.json \
  -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem

# Userspace app or server (x86_64 SSE2 + inline stack probes)
cargo +nightly build --release \
  --manifest-path apps/jot/Cargo.toml \
  --target ./x86_64-sex-app.json \
  -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem

# AArch64 HAL / kernel check
cargo +nightly check \
  --manifest-path crates/sex-arch-aarch64/Cargo.toml \
  --target ./aarch64-sex.json \
  -Z build-std=core,alloc
```

### 1.3 Zero Static Font Embeds (`SharedFontPool` / `SXFP` v1)

SexOS prohibits statically embedding TrueType/OpenType font blobs in individual application binaries. Instead, `sexdisplay` maps a single read-only, FNV-1a-verified **`SharedFontPool` (`SXFP` v1)** region (`crates/sex-font/src/shared_pool.rs`) shared zero-copy across all UI clients:

- **Cargo configuration:** Every app depending on `sex-font` **must** set `default-features = false` (never enabling `bundled-fonts`) so glyph shaping reads directly from the shared `SXFP` mapping.
- **Current fleet posture (`docs/perf/EFFICIENCY_REPORT.md`):** `0` direct app font embeds and `0` bundled-font Cargo flags across `97` apps; `30` apps migrated to `SharedFontPool` (**~262.4 MiB** deduplicated, **Fonts=GREEN**).
- **Automated ELF verification:** `scripts/record_elf_baselines.py` parses ELF64 `.rodata` sections and scans for SFNT magic headers (`0x00010000` / `OTTO`) to guarantee zero font-embed regressions in release binaries.

---

## 2. The Self-Hosting Developer Loop

SexOS ships a complete, `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` self-hosting development stack covering editing, debugging, crash forensics, and reproducible packaging.

```mermaid
flowchart LR
    JOT["Jot IDE<br/>LSP · DAP · Git-Blame"] --> PKG["sex-pkg<br/>Build Cache · SPDX SBOM · AirGapBundle"]
    PKG -->|"graft / hotswap"| RUN["SexOS Runtime / QEMU"]
    RUN -->|"Yarn · Kitty · GDB-RSP · SXCD v1"| SPINDLE["Spindle<br/>Terminal · Debugger · Crash Inspector"]
    SPINDLE -->|"Sanitized Backtrace & Jump-to-Source"| JOT
```

### 2.1 `Jot` IDE (`apps/jot/src/ide_workspace_ui.rs`)

`Jot` is the self-hosting IDE workspace controller (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`) integrating:

- **Multi-Tab Buffer Management & LSP Diagnostics:** Tracks `LspDiagnostic` entries with normalized 1-based line/column spans, `DiagnosticSeverity::{Error, Warning, Hint}` squiggles, source attribution (`rustc`, `jot-lsp`), and jump-to-next-error navigation.
- **Autocomplete & Goto-Definition:** Prefix-filtered completion popup (`MAX_AUTOCOMPLETE_VISIBLE = 32`) paired with goto-definition navigation and bounded back-jump history (`MAX_JUMP_HISTORY = 64`).
- **DAP Drawer:** Manages Debug Adapter Protocol breakpoints, stepping state, and watch expressions inline with the editor workspace.
- **Git-Blame & Gutter Diff:** Renders `Added`, `Modified`, and `Deleted` gutter indicators alongside inline blame tooltips without leaving the buffer.

### 2.2 `Spindle` Terminal, Debugger & Crash Inspector

`Spindle` combines two `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` controllers under `apps/spindle/src/`:

1. **Live Workspace & Debugger Controller (`apps/spindle/src/debugger_terminal_ui.rs`):**
   - **Split-Pane Layout (`SpindleUiController`):** Composes `Terminal`, `GdbDebugger`, and `CrashInspector` panes in single, horizontal, or vertical splits (`20%..80%` split ratio).
   - **`Yarn` Terminal & Kitty Graphics:** Retains up to `MAX_TERMINAL_LINES = 1024` scrollback lines and renders inline `KittyPlacementView` graphics under a strict `16 MiB` memory cap (`DEFAULT_KITTY_MEMORY_CAP_BYTES`, `MAX_KITTY_PLACEMENTS = 128`) with deterministic FIFO eviction and viewport scroll clipping.
   - **Safe OSC 8 Hyperlinks:** Tracks up to `MAX_OSC8_LINKS = 256` links (`MAX_URI_LEN = 2048`), rejects unsafe URI schemes (`javascript:`, `vbscript:`, `data:`, `file:`, control characters), and routes clicks through `Collar` capability grants to `Kaleidoscope`, `Quil`, or `Linen`.
   - **GDB-RSP Debugger Pane:** Manages up to `MAX_GDB_BREAKPOINTS = 256` breakpoints/watchpoints, register diff highlighting, source-line stepping (`MAX_SOURCE_LINES = 512`), and framed `$payload#xx` RSP wire commands.

2. **`SXCD` v1 Crash Dump Analyzer (`apps/spindle/src/crash_dump_analyzer.rs`):**
   - **Deterministic Binary Codec:** Validates `SXCD` magic (`b"SXCD"`), version `1`, 96-byte fixed header, strict bounds (`MAX_FRAMES = 64`, `MAX_SYMBOLS = 1024`, `MAX_RAW_STACK_BYTES = 4096`), and IEEE CRC-32 integrity.
   - **Fault Classification & Unwinding:** Classifies x86_64 exceptions (`NullPointerDeref`, `PkuProtectionKeyViolation`, `StackGuardOverflow`, `NxExecutionFault`, `WriteToReadOnly`, `DivideByZero`, `GeneralProtection`, `KernelPanic`) using exception vectors and page-fault error bits (`PF_ERR_PRESENT`, `PF_ERR_WRITE`, `PF_ERR_ID`, `PF_ERR_PK`), unwinds frame pointers with alignment/monotonicity/cycle guards, and resolves module symbols.
   - **Privacy-Sanitized Export (`sanitize_crash_report`):** Strips raw stack memory bytes and redacts user home paths and bearer/token credentials while preserving fault classification and symbolized backtraces for bug reports.

### 2.3 `sex-pkg` Package Registry, Build Cache & SBOM (`crates/sex-pkg/src/`)

`sex-pkg` provides deterministic, supply-chain-verified package and build-artifact management for `graft`, `prune`, and `hotswap` workflows:

- **Multi-Mirror Registry & SemVer Solver (`registry_mirror.rs`):** Pure-Rust FIPS 180-4 `Sha256Hasher` verification on every fetched blob; `RegistryMirrorPool` prioritized failover with automatic quarantine of tampered mirrors; deterministic `SemVer` / `VersionReq` backtracking solver (`^`, `~`, `>=`, `=`, `<`, `<=`, `>`) with diamond-dependency resolution and cycle detection.
- **Offline Air-Gapped Bundles (`AirGapBundle` in `registry_mirror.rs`):** Self-contained, integrity-verified export/import bundles for disconnected SexOS nodes ready for `graft`, `prune`, and `hotswap`.
- **Content-Addressed Incremental Build Cache (`build_cache.rs`):** Computes canonical `BuildFingerprint` SHA-256 digests (`FINGERPRINT_DOMAIN = b"SexPkg build-cache fingerprint v1\0"`) over `(compiler_version, target_triple, flags, sorted_source_hashes, sorted_dep_fingerprints)` with bounded LRU eviction and payload digest verification on every read.
- **SPDX License Audit & SBOM Export (`lockfile_audit.rs`):** Evaluates locked dependencies against `DEFAULT_SPDX_ALLOWLIST` (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`), security advisory version ranges, yanked flags, and duplicate-major bloat, emitting a compact CycloneDX 1.5-lite JSON SBOM.

---

## 3. Booting & Testing in QEMU

### 3.1 Reproducible UEFI GPT + FAT32 ESP Disk Images (`scripts/build_uefi_disk_image.py`)

Build and independently verify a spec-compliant sparse GPT image containing all 5 canonical SexOS partitions (`SEXOS-ESP`, `SEXOS-SLOT-A`, `SEXOS-SLOT-B`, `SEXOS-LIVE-OVERLAY`, `SEXOS-VAULT`) plus a real FAT32 ESP (`EFI/BOOT/BOOTX64.EFI`, `LIMINE.CFG`, `MANIFEST.JSN`):

```sh
# Build a compact CI test image and verify GPT headers, CRC-32, and FAT32 ESP
python3 scripts/build_uefi_disk_image.py \
  --compact-test-mib 64 \
  --output /tmp/sexos-test.img \
  --verify
```

The standalone `verify_uefi_disk_image()` parser validates LBA 0 Protective MBR (`0xEE` / `0x55AA`), Primary & Backup `EFI PART` headers and IEEE CRC-32 checksums, all 5 partition entries, and the FAT32 BPB/FSInfo/directory tree without trusting builder state.

### 3.2 Deterministic QEMU Boot Profile Matrix (`scripts/qemu_boot_matrix.py`)

`scripts/qemu_boot_matrix.py` generates reproducible QEMU argv commands across host accelerators (`hvf`, `kvm`, `tcg`) and discovers `OVMF_CODE.fd` / `AAVMF_CODE.fd` firmware automatically:

| Profile | Architecture & Machine | Purpose |
|---|---|---|
| `x86_64-uefi-live` | Q35 + OVMF + VirtIO-GPU/Net/Blk | Standard Live-USB boot + serial stdio (`-no-reboot`) |
| `x86_64-uefi-ab-hotswap` | Q35 + OVMF + dual A/B disk + `i6300esb` watchdog | Atomic A/B `hotswap` and `Reboot` rollback testing |
| `x86_64-virtio-gpu-240hz` | Q35 + OVMF + VirtIO-GPU-GL + VirtIO-Sound (4 vCPU / 4 GiB) | Desktop studio & high-refresh graphics profile |
| `aarch64-virt-uefi` | ARM64 `virt` + GICv3 + `cortex-a72` + AAVMF | Wave 38+ ARM64 bring-up & conformance |

Common CLI invocations:

```sh
# List all 4 canonical profiles
python3 scripts/qemu_boot_matrix.py --list

# Print exact deterministic QEMU command for a profile
python3 scripts/qemu_boot_matrix.py --profile x86_64-uefi-live --print-cmd
python3 scripts/qemu_boot_matrix.py --profile aarch64-virt-uefi --print-cmd

# Verify captured serial boot log for readiness markers and zero fatal faults
python3 scripts/qemu_boot_matrix.py --verify-serial-log /tmp/sexos-serial.log
```

Serial verification asserts both required readiness markers (`[boot.self_wait.sealed]` and `silk-shell ready`) and fails immediately on `KERNEL PANIC`, `DOUBLE FAULT`, `TRIPLE FAULT`, or boot timeout.

### 3.3 Parallel Boot DAG & Cold-Boot Telemetry (`scripts/verify_boot_telemetry.py`)

Verify the 13-organ parallel cold-boot DAG from live serial logs (`[boot] organ=<name> start_ms=<n> ready_ms=<m> deps=<a,b>`) or JSON/NDJSON telemetry:

```sh
# Validate canonical 13-organ DAG and print ASCII Gantt timeline
python3 scripts/verify_boot_telemetry.py --self-test

# Verify a live QEMU serial capture against the < 1,500 ms 1.0 GA cold-boot budget
python3 scripts/verify_boot_telemetry.py --serial-log /tmp/sexos-serial.log
```

`verify_boot_telemetry.py` checks DAG acyclicity via Kahn's algorithm, verifies strict dependency-readiness ordering, detects `SELF_WAIT` / deadlock markers, and enforces the **`< 1,500 ms`** 1.0 GA cold-boot budget.

---

## 4. Running the Complete Verification Gates

Before opening a PR or cutting a release candidate, run the full 5-pillar verification suite from the repository root:

| Gate | Command | What It Verifies |
|---|---|---|
| **Unified Next-Wave Gates** | `python3 scripts/run_next_wave_gates.py` | All 19 core Python guardrail, proof, scoreboard, binary-budget, x17-tether, crash-recovery, readiness-audit, UI-naming, license/bridge, efficiency, competitive-matrix, and architecture-invariant suites. Supports `--fast`, `--suite <name>`, `--json-out`, `--markdown-out`, `--exec-summary`. |
| **Formal Verification Proofs** | `python3 scripts/run_formal_proofs.py` | All 11/11 formal proof suites (8 standalone `rustc` proofs + 3 `cargo test` integration suites) covering capability isolation, PKU transitions, IPC v2, and scheduler invariants. |
| **Wave 29 Release Benchmarks** | `python3 scripts/run_wave29_benchmarks.py` | All 6/6 optimized benchmark suites (`display-and-ipc`, `kaleidoscope`, `storage-and-net`, `studio`, `ui-layout`, `boot-dag`) with metric extraction and zero-failure enforcement. |
| **ELF64 Baselines & Font Audit** | `python3 scripts/record_elf_baselines.py` | Parses ELF64 sections (`.text`, `.rodata`, `.data`, `.bss`, `file_size`), checks `docs/perf/binary_budgets.json`, and verifies zero SFNT font embeds (`SharedFontPool` compliance). |
| **Fuzz Harness Compilation** | `cd fuzz && cargo check --locked` | Ensures `sexos-fuzz` libFuzzer targets (`sex-archive`, `sex-image`, `sex-html`, `sex-http`, `sex-font`, `sex-volumes`, `sex-mail`, `sex-ebook`, `sex-feed`, etc.) stay in sync with locked crate APIs. |

Quick targeted UI terminology guardrail check:

```sh
python3 -m unittest scripts/tests/test_ui_naming_guardrails.py
```

---

## 5. Contribution Guardrails

All contributions are bound by `docs/DESIGN_GUARDRAILS.md` and enforced mechanically in CI:

1. **Kernel Line Budget (`24,700` non-blank lines):**
   - `scripts/tests/test_kernel_design_guardrails.py` enforces `KERNEL_LINE_BUDGET = 24_700` non-blank `.rs` lines under `kernel/src`.
   - Ring 0 keeps **mechanism only** (address space/frames, PKU keys, capabilities/revocation, PDX IPC, scheduling, interrupt routing, PCI enumeration/leases, IOMMU, timers, stop screen). Device drivers, filesystems, network protocols, desktop logic, and ACPI AML (`servers/sexacpi`) belong in ring-3 servers.
   - Raising the budget requires a documented rationale row in `docs/DESIGN_GUARDRAILS.md` §1 in the same PR.
   - The kernel must never depend on compatibility crates (`sex-libc`, `sex-std`, `sex-app`, `relibc`, `tuxedo`, etc.) or add Unix-shaped modules (`fork.rs`, `pipe.rs`, `socket.rs`, `vfs.rs`, etc.).

2. **Zero Server Monoliths (`> 5,000` lines):**
   - `scripts/tests/test_resource_efficiency_audit.py` and `scripts/tests/test_wave22_architecture_invariants.py` enforce a decomposition watchlist threshold of **`5,000` lines** and a monolith alert threshold of **`10,000` lines** across all 8 audited core servers (`silk-shell`, `sexdisplay`, `sexnet`, `sexfiles`, `sexusb`, `sexdrive`, `sexbell`, `collar`).
   - All 8 servers must remain at **0 monoliths / 0 watchlist files** (**GREEN**). Decompose new features into focused submodules instead of growing `main.rs`.

3. **Pinned `main.rs` & Timed-Wait Source Rules (`scripts/self_wait_pins.py`):**
   - Timed-wait causal sources — including SHA-256-pinned server entrypoints such as `servers/sexnet/src/main.rs` and `servers/sexusb/src/main.rs`, plus `fn-v1:` / `wait-v1:` kernel and `sex-pdx` pins — are tracked in `scripts/self_wait_pins.py`.
   - **Default rule:** Do **not** modify pinned `main.rs` files for routine feature work. Mount new modules from unpinned sibling modules (e.g., `servers/sexnet/src/web.rs` or `servers/sexusb/src/usb.rs`).
   - If a reviewed timed-wait change is genuinely required, append a single new pin line with surrounding blank lines in `scripts/self_wait_pins.py` (never edit or reorder existing lines in place, because `.gitattributes` uses `merge=union`).

4. **Canonical SexOS UI Terminology (`docs/DESIGN_GUARDRAILS.md` §6):**
   - Every user-facing string, command label, permission prompt, and doc uses canonical SexOS vocabulary:
     - **`graft`** (adding SexOS to a disk, adding a program, package, or extension)
     - **`prune`** (removing a grafted program, package, or extension)
     - **`hotswap`** (reboot-free kernel or system upgrade)
     - **`Reboot`** (never "Restart")
   - Ambient root-escalation terms and non-canonical legacy verbs are strictly forbidden in production UI strings and docs; `Collar` grants scoped capabilities instead.
   - All 5 curated Weft / Tatami theme presets (`Noir`, `Alabaster`, `Nord`, `Tokyo Night`, `Rose Pine`) must stay synchronized across `crates/weft/src/theme.rs` and `apps/settings/src/model.rs`.
   - Enforced mechanically by `scripts/tests/test_ui_naming_guardrails.py`.

5. **Temporary Bridges & Clean Tree Hygiene:**
   - Any temporary Linux driver bridge (GPL-2.0-only or `tuxedo`-dependent) must have a row in `docs/BRIDGE_LEDGER.md` with its native REA replacement plan before merge.
   - Never commit `.bak` or `.patch` leftovers under `kernel/`, `servers/`, `apps/`, `crates/`, or `scripts/`.
