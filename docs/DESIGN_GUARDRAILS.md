# SexOS design guardrails: staying a SASOS microkernel, not a slow Linux

Status: binding project rule, approved by Andreas on 2026-11-09.
Audit that produced it: `docs/handoff/LINUX_DRIFT_AUDIT_2026_11_09.md`.
Ledger it requires: `docs/BRIDGE_LEDGER.md`.
Host test that enforces the mechanical parts: `scripts/tests/test_kernel_design_guardrails.py`.

SexOS wants to match and beat Linux on what a machine can do. It does not want to become
Linux. We adopt ideas and permissively licensed code into SexOS's own design (one address
space, PKU organs, capabilities, PDX IPC, servers outside the kernel). These rules keep
that true while we move fast on real hardware.

## 1. The kernel keeps mechanism, servers keep policy and devices

The kernel does: address space and frames, PKU keys, capabilities and their revocation,
PDX IPC, scheduling, interrupts and their routing, PCI enumeration and device leases, IOMMU
setup, timers, and the few things only ring 0 can do when everything else is dead (the
stop screen, the crash log, a fixed-hardware reset or power off).

The kernel does not do: device drivers, filesystems, network protocols, firmware
interpreters (AML), window or desktop logic, or anything a capability-holding server could
do from ring 3. When a feature needs a little ring-0 help, add the smallest mechanism
(a lease, a capability kind, an interrupt route) and put the feature in a server.

- New kernel code is named in its PR as kernel growth, with the reason it cannot be a
  server.
- The kernel's code has a budget (`KERNEL_CODE_BUDGET` in the host test): code lines under
  `kernel/src` after rustfmt lays the code out its standard way. Comments and blank lines
  are free, and joining statements on one line does not lower the count, so write the
  kernel to be read. Raising it is allowed, but the PR that raises it says why in this
  file's table below. Rows before 2026-12-04 count non-blank lines as written.
- Firmware is untrusted input. Running it in ring 0 (where PKU does not apply) is a
  kernel-growth decision that needs Andreas's OK, not a default.

| Date | Budget | Reason |
|------|--------|--------|
| 2026-11-09 | 21,500 | Baseline after removing dead POSIX/Linux-shaped stubs (18,383 lines). Headroom covers the open boot-log/stop-screen (#78), VMD enumeration (#84) and lease (#79) work. ACPI AML in ring 0 (#70, #82) is the open question in the audit. |
| 2026-11-10 | 21,500 | Unchanged. AML moved out of ring 0 into `servers/sexacpi` (Andreas, 2026-11-10). The kernel keeps FADT reset/S5, the SCI route, the `Power` check and a filtered firmware window (I/O ports, MMIO and PCI config that refuse RAM, kernel-owned ports and BARs). |
| 2026-11-10 | 21,500 | Unchanged. #78 (stop screen, which must stay in the kernel) and #86 (IOMMU page tables, mechanism) took the kernel to 22,121 and turned master red. The fix removed the historical in-kernel e1000 bring-up probe from `hal/pci.rs` (3,266 lines: NIC rings, ARP/ICMP/UDP/TCP/DNS/HTTP frames, off unless built with `SEXOS_BOOT_NIC_DIAGNOSTICS=1`). That is a protocol stack in ring 0, and SexNet owns NICs. Kernel now about 18,600 lines. |
| 2026-11-10 | 21,500 | Unchanged. A 22,500 raise for #89 (scheduler latency classes, ~115 lines, landed with #96) was dropped: after the NIC probe removal the kernel is ~18,700 lines with them included. |
| 2026-11-10 | 21,500 | Unchanged. Display and Shell restarting in place adds about 30 lines of mechanism (keep their BOOT pages, end a domain at its next syscall); the desktop logic for coming back lives in Shell. |
| 2026-11-14 | 22,700 | Drag VM mechanism (SYS_VM, VMX root, EPT, vCPU run), approved by Andreas 2026-11-14. Raise of 1,200 over 21,500; D1 (`kernel/src/vmx.rs` plus hooks) added about 560 lines, so SVM (D5) and later phases share the rest. |
| 2026-11-14 | 22,700 | Unchanged. Cufflinks boot start (W1b) adds 27 kernel lines, all BOOT wiring: spawn domain 52 (like Denim), pair the `bt_hci` region with SexUSB, grant SexUSB's wake route and Cufflinks's Files route, and hand it the firmware pack (the Wi-Fi pack grant made generic). No Bluetooth protocol code in ring 0; kernel 20,199 lines. |
| 2026-11-15 | 22,700 | Unchanged. Cufflinks headphones (W3) add 3 kernel lines, BOOT wiring only: pair the `bt_audio` region between Bell and Cufflinks. SBC, SDP, AVDTP and the routing of Bell's mix all live in `crates/sex-bt`, Cufflinks and Bell. |
| 2026-11-15 | 22,700 | Unchanged. The Bluetooth pairing prompt (W2b) adds 4 kernel lines, BOOT wiring only: pair the `bt_ui` region between the Shell and Cufflinks and grant Cufflinks its wake route to the Shell. The panel, the commands and the pairing policy live in `sex_pdx::bt_ui`, the Shell, Display and Cufflinks; kernel 20,619 lines. |
| 2026-11-17 | 22,700 | Unchanged. The IPC fast path (#308, WS4) adds about 270 kernel lines, all mechanism: syscalls 102/103 (a call or reply that waits gets its answer or next request in registers, `ipc/recv.rs`), same-core handoff that skips housekeeping for the partner's turn, a short spin for a partner's answer before halting, and the deadline class (`scheduler_deadline.rs`, syscall 104: earliest deadline first, at most half of each 10 ms window per core). Which work is deadline work stays the task's own choice; the kernel only bounds it. Kernel 20,508 lines (+270). |
| 2026-11-17 | 22,700 | Unchanged. Protection views with PCID (plan Phase 5b, decision D2) add 221 kernel lines, all mechanism: `views.rs` (extra roots over the one translation, PCID tags, per-core stale marks) and `views_rules.rs` (which tables a view copies). Which spans a view opens stays BOOT's layout and the program row's own grants; `program_tenancy` loses its turn-taking (-42). |
| 2026-11-18 | 22,700 | Unchanged. IPC v2 (kernel plan phase 2) adds about 740 kernel lines, all mechanism: endpoint, one-shot reply and notification objects (`ipc_v2/`) and syscalls 105 SYS_ENDPOINT and 106 SYS_NOTIFY over authority v2 object capabilities (badges, rights, generations). Who serves what stays a server's choice. The old mailbox path (credits, reply queues, rings, about 400 lines) goes once Files and sex-app move to endpoints. Kernel about 21,500 lines. |
| 2026-11-19 | 22,700 | Unchanged. Drag D5, the AMD SVM backend for SYS_VM, adds about 260 kernel lines inside the Drag allowance of 2026-11-14: `kernel/src/svm.rs` (EFER.SVME, VMCB, nested page tables, VMRUN with GIF held across the switch) and a vendor dispatch in `vmx.rs`. Exit translation to the VMX-shaped record is host code in `sex_pdx::vm::svm`. VMs, loans, the syscall and every VMM decision stay where they were; kernel 21,171 lines. |
| 2026-11-19 | 22,700 | Unchanged. Device power part 1 adds about 155 kernel lines, all mechanism: `pci_power.rs` (ECAM page per function at BOOT, the BOOT link-power pass, syscall 86 `OP_POWER` for a device the caller already holds, the sleep notice to lease holders). Which link states are safe, latency checks, quirks and what a D-state change saves live in the host-tested `crates/sex-pcipm`. |
| 2026-11-19 | 22,700 | Unchanged. Kernel pass 2 K4 (C-states) adds about 55 kernel lines, all mechanism: `hal/acpi.rs` keeps every MWAIT `_CST` state the ACPI service reports, counts idle entries per state, and on each idle enters the state `crates/sex-idle` (host-tested) picks from the time to the next tick and the core's recent idle lengths; `apic.rs` reads the time to the next tick. The choice and its limits are the crate's and the power profile's. |
| 2026-11-19 | 22,700 | Unchanged. PCIe native hot-plug H1 (`kernel/src/hotplug.rs`) adds about 230 kernel lines, all mechanism: find hot-plug ports at BOOT, look at each slot from the core-0 tick, number buses and write BAR and bridge-window addresses below a port when devices arrive, quiet them when they leave. The rules (settle, power, link, attention button, window planning) live in `crates/sex-hotplug`, a pure crate with host tests. Kernel about 21,160 lines. |
| 2026-11-21 | 24,500 | Landing the open PR sweep before the first x17 R1 bare-metal run (Andreas, 2026-11-21: every open PR merged on green before the USB image). #466 (DF clear on interrupt entry, PKU gates P6.2b-d, K2 lifecycle) meets the 2026-11-21 master at 23,056 lines, and #457 (I/O lanes), #459 (driver restart), #478 (SMAP K7a), #396 (Denim D3-D5) and #426 (IPC v2 counters) still add mechanism. All of it is mechanism; policy stays in servers and host-tested crates. The raise is temporary: K1's deletions (old mailbox path, about 900 lines, kernel pass 2 plan) bring the kernel back under 22,700, and that PR lowers the budget again. |
| 2026-11-27 | 24,600 | Live work on the x17 without reboots (Andreas, 2026-11-27: update, hot-swap and restart over the tether, never Ventoy again). The kernel gathers a hot-swap image in parts (`OP_HOTSWAP_PART`), so Spindle, which has no heap, never holds 8 MiB; and Spindle's BOOT power grant gains `RESTART_ONLY` so a tethered update can be tried. About 15 lines of mechanism; the K1 deletions still bring the budget down. |
| 2026-11-28 | 24,700 | The x17's built-in trackpad (Andreas, 2026-11-28: fix the internal trackpad). Firmware leaves the touchpad's Serial IO I2C controller (00:15.0) with an empty 64-bit BAR, so no driver can reach the pad. BOOT discovery now gives such a BAR an address above firmware's own 64-bit assignments on that bus (`PciDevice::assign_boot_bar64`, about 80 lines of mechanism, BOOT-only). It has to be in the kernel because BARs are placed before leases are granted. The K1 deletions still bring the budget down. |
| 2026-11-30 | 24,800 | Disk reads well ahead of Linux (Andreas, 2026-11-30: fix the shape of the I/O path). Big file reads go from the drive straight into the program's own memory: a program offers its read buffer (`OP_OFFER`) and Files lends exactly that to the disk driver's IOMMU domain for that one read (syscall 90 `OP_LEND_CLIENT` / `OP_RETURN_CLIENT`, about 110 lines). It has to be in the kernel because only the kernel can map one domain's frames for another's devices and keep them from being freed or paged out meanwhile (`vmx::lent`/`vmx::revoke` hooks; a program that ends mid-read has its device addresses moved to a spare page). The K1 deletions still bring the budget down. |
| 2026-12-04 | 34,100 formatted code lines | A new measure, not growth (Andreas, 2026-12-04: make the kernel half its size, with all of its functions kept; are comments counted?). The old count took every non-blank line, comments included, and was met partly by squeezing code: master at 24,251 counted lines is 20,426 code lines as written and 33,686 once rustfmt lays them out. The budget now counts those formatted code lines, with the same headroom as before (about 700). The same PR removes about 40 functions nothing calls (compiler-proven, `docs/handoff/ledger/2026-12-04-kernel-dead-code.md`), which leaves the kernel at 33,417. The goal is 17,000, and each stage of the shrink plan lowers this number. |
| 2026-12-04 | 33,500 | Lowered. BOOT's 33 fixed service routes left `init` for a table (`sex_pdx::boot_routes`, about 190 lines, host-tested against the boot log line for line); the kernel walks it with one short loop. Kernel 33,417 to 32,840. Same grants, same log lines on a full boot. |
| 2026-12-05 | 32,200 | Lowered. The AArch64 bring-up image (QEMU virt) was a second program kept inside `kernel/src/arch/aarch64`; it shares no code with the x86 kernel. It is now its own crate, `kernel-arm64/`, and builds again (inside the kernel crate it had stopped compiling). Kernel 33,502 to 32,125. Nothing in the x86 kernel changed. |
| 2026-12-05 | 32,500 | Raised by 300 for two generic mechanisms native Vulkan needs: a service is told when the program it serves ends, and can lend that program a page of its own (297 lines, mostly in `app_resources`, no device names). Kernel 32,125 to 32,422. The goal stays 17,000. |
| 2026-12-05 | 32,150 | Lowered. Unit tests that sat inside `kernel/src` files moved to `kernel/tests/unit/` (each file still includes its tests under `cfg(test)`, so the same tests run), and code nothing calls was deleted: the scene snapshot ring in `syscalls` and the empty `initrd` module. Kernel 32,422 to 32,053. No behaviour change. (`va_allocator` keeps its tests inline: a Display host gate embeds that file as text.) |
| 2026-12-05 | 31,950 | Lowered. Device move, slice 3a: the table saying what BOOT grants each class-leased controller (which BAR, how much of it, command bits, DMA pool) left the kernel for `sex_pdx::lease_kind`, where a host test reads it; the three near-identical command grant builders (wired, class, virtio) became one `boot_memory::lease_command`; every device lease is built by one `devmgr::cap`. Kernel 32,053 to 31,857. Same checks, same grants; only the `[boot.class.command]` and `[boot.virtio.command]` log lines changed shape (nothing reads them). |
| 2026-12-05 | 31,550 | Lowered. Device move, slice 3b: PCIe hot-plug slot life and the numbering and placing of arrivals left the kernel's timer interrupt for the ACPI service (`servers/sexacpi/src/hotplug.rs`, same rules in `sex_hotplug`, same log lines). `kernel/src/hotplug.rs` keeps two facts: which ports BOOT recorded (`FW_HOTPLUG` lists them) and that `FW_PCI` may write BARs, bridge buses and windows only on buses below one of them. Kernel 31,857 to 31,466. The core-0 tick no longer reads config space. |
| 2026-12-05 | 31,000 | Lowered. Program move, slice 4a: the pure program rules (who may activate, acknowledge or query an incarnation; which private pages a run gives back and a successor restores; what a valid BOOT catalog is) left `kernel/src/app_resource_state.rs` and `app_catalog_state.rs` for the crate `sex-program-rules`, which the same host tests include. The kernel calls them under the same names. Kernel 31,455 to 30,929. No behaviour change. |
| 2026-12-05 | 30,900 | Lowered. Program move, slice 4b: programs, program records and replaced services each had their own copy of "write the file's bytes, apply relocations, scan the code pages". They now share `sex_pdx::program_image::fill` and `sex_pdx::program_code::scan_pages`, both host-tested. Kernel 30,929 to 30,855. No behaviour change. |
| 2026-12-05 | 30,950 | Raised by 50. Two PRs crossed: #1107 (display languages) added 49 lines to `boot_memory.rs` and `init.rs` while it was checked against 31,000, and #1137 lowered the budget to 30,900 at the same time, which left master at 30,904. This row covers that and the three security round 2 fixes (+15: a restarting lender's loans end before its frames are reused; only top-level hot-plug ports open the firmware PCI window). Kernel 30,919. |
| 2026-11-20 | 22,700 | Unchanged. Generic device leases for Saddle (the Harness driver SDK's host service) add about 25 net kernel lines, all mechanism: a `Generic` lease kind beside HDA/AHCI/Wi-Fi/Serial IO (BAR0 view, memory and bus-master bits, its own DMA pool; the lease carries a marker bit so the command path knows its kind), BOOT spawning Saddle as domain 54, and Saddle in the restart table. Which devices Saddle gets is data (`sex_hwdb::manifest::SADDLE`, exact ids only, consulted last); every driver decision is in `servers/saddle` and the driver crates. |
| 2026-11-29 | 24,650 | Crossdress Linux L1 (Andreas, 2026-11-29: run any Linux program at near-native speed; plan `docs/handoff/CROSSDRESS_LINUX_VM_PLAN_2026_11_29.md`). `SYS_VM` op 9 `VCPU_MSRS` switches a vCPU's STAR/LSTAR/CSTAR/SFMASK/KERNEL_GS_BASE around each entry (VMCB fields on AMD, loaded before VMLAUNCH and restored after on Intel), so a guest's own `syscall` and `swapgs` work. About 25 lines, inside the Drag allowance of 2026-11-14 (about 380 of its 1,200 lines left before this). Every MSR policy stays in `drag-vmm`. |

## 2. No Linux-shaped kernel API

- No fork, exec, pipes, signals, file descriptors, sockets, ioctl or errno in the kernel.
  A SexOS program is a run of its BOOT row holding capabilities, not a Unix process.
- POSIX, C library, Rust `std`, sockets and any other compatibility layer live in
  libraries linked into the program (`sex-libc`, `sex-std`, `sex-app`) or in a server,
  and are built on PDX calls and capabilities. They never add a syscall that exists only
  to look like Linux.
- The kernel crate never depends on a compatibility crate (`sex-libc`, `sex-std`,
  `sex-app`, `relibc`, `sexc`, `tuxedo`, ...). The host test checks this.
- A compatibility library has no more authority than the program it is linked into: a
  socket is a flow the program's own window holds, a file is a grant the program's own
  row holds. No ambient namespaces.

## 3. Linux drivers are temporary bridges; native drivers are the goal

The aim for every device is a native SexOS driver: written in Rust for SexOS, running as
its own server on a leased device, built from specs, datasheets, our own reverse
engineering (REA) and permissively licensed references.

A **bridge** is a driver that runs Linux driver code (normally GPL-2.0-only) inside a
SexOS driver server through Tuxedo or a similar adapter, to get hardware working before
the native driver exists. Bridges are allowed, and they are always temporary:

1. Every bridge has a row in `docs/BRIDGE_LEDGER.md` before it merges: what it wraps,
   the upstream source and licence, the server it runs in, and its REA replacement
   (a tracked issue or thread, the plan, and what "replaced" means for that device).
2. A bridge runs in ring 3 in its own organ, on a leased device, behind the IOMMU. It is
   never linked into the kernel and never into a GPL-3-only crate.
3. When the native driver passes the same gates on the same hardware, the bridge is
   deleted in that PR or the next one, and its ledger row moves to "Retired".
4. A bridge that has had no progress on its replacement for 90 days is raised with
   Andreas, not left to become permanent.
5. Licensing: only crates a driver links (`sex-pdx`, `sex-rt`, `sex-hwdb` and the other
   driver-facing crates) are `GPL-2.0-or-later OR MIT`, so GPL-2.0-only driver code can
   link them. Everything else stays GPL-3.0. The dual licence exists for bridges; it does
   not make Linux code a permanent part of SexOS.

Using Linux, BSD or vendor sources as **reference** (register meanings, quirks, default
values, firmware file names) while writing native code is normal and is not a bridge.
Those drivers still get a ledger row in the "native" table, so we know which Linux
behaviour we copied and must confirm on real hardware. Copying GPL-2.0-only code into a
GPL-3.0 crate is never allowed.

Firmware blobs a device needs (Wi-Fi microcode, NVIDIA GSP) are not bridges, because
they run on the device, not the CPU. They get a row in the ledger's firmware table.

## 4. Adopt ideas into SexOS's shape

When we take an idea from Linux (runtime power management, KMS, mac80211, ...), we take
the behaviour, not the structure. It is mapped onto organs, capabilities and PDX: a
subsystem that is one tree inside Linux becomes a server or a library in the organ that
owns the device. A PR that adopts a Linux design says what it changed to fit SexOS.

## 5. How this is checked

- `scripts/tests/test_kernel_design_guardrails.py` (runs with the host unit tests in CI):
  kernel dependencies, Linux-shaped kernel source files, stray backup files in the
  kernel, the kernel line budget, and that every GPL-2.0-only or Tuxedo-using component
  has a bridge ledger row.
- Reviews of PRs that touch `kernel/` read section 1. Reviews of driver PRs read
  section 3 and update the ledger.

## 6. Names follow the SexOS themes

Rule set by Andreas on 2026-11-14. Every app, service and user-facing component has a
themed name. Plain names ("Files", "Settings", "Web", "Player") are not allowed; the one
exception is **Jot**, the notepad.

The themes:

- **Fabric.** Spindle is the core everything is spun under; what it makes are fabrics:
  Silk (the UI system), Linen, Atlas, Collar, Mesh, Bell, Quil, Yarn, and Andreas's
  further words loom, needle, thread, weft, shuttle, denim and leather. Tuxedo, the
  Linux driver bridge, is dressed for visiting.
- **Romance and love.** Qupid, the media player.
- **Psychedelic.** Kaleidoscope, the browser.
- **Sex puns.** sexdrive (storage drivers), BDSM (the Block Device Storage Manager), sexfiles,
  sexnet, Patchwork (the app store, program `sexshop`).

When a newer program and an older themed one do the same job, the better implementation
keeps the themed name and absorbs the other's features and plans. The loser is removed,
not kept beside it. Renamed programs keep their old command as an alias in Spindle for a
while, so scripts and habits keep working; aliases are dropped once nothing uses them.

### Words for putting software on and upgrading it

Set by Andreas on 2026-11-29. What the person sees uses these words; code, ABI and
on-disk names may keep older ones until a rename is cheap and safe.

- **Graft** replaces "install" everywhere: putting SexOS on a disk, adding a program or
  package, a browser extension, a Kodi add-on. "Graft" is what an arborist does in a living
  system: join a new part to what is already growing. Forms: graft, grafted, grafting.
  Taking a grafted program, package or extension off is **Prune** (not "uninstall" or
  "remove"). The old `install`, `remove` and `uninstall` commands stay as aliases.
- **Hotswap** is a kernel or system upgrade that needs no reboot.
- Not used: "inject", "hotwire".
- Say **Reboot**, not "Restart".

### Canon names and roles

| Name | What it is | Code |
|---|---|---|
| Spindle | The terminal and command surface everything is spun under | `apps/spindle` |
| Yarn | Spindle's command session | silk-shell `YarnSession` |
| Silk | The UI system: shell, panel (silkbar), client library | `servers/silk-shell`, `servers/silkbar`, `crates/silk-client` |
| Quil | The code editor and workstation | `servers/quil` |
| Jot | The notepad (the one plain-name exception) | `apps/jot` |
| Linen | The object system | `servers/linen` |
| Atlas | Desktop overview and workspaces | silk-shell |
| Bell | The notification system | `servers/sexbell` |
| Collar | Authority: grants and app permissions | silk-shell, sexfiles |
| Mesh | The capability graph and the system overview | silk-shell |
| Kaleidoscope | The browser | `apps/web` (to become `apps/kaleidoscope`) |
| Qupid | The media player and its music library (`--library`) | `apps/play`, program `/bin/qupid` |
| Patchwork | The app store (was sexshop until 2026-11-29) | `apps/store`, program `sexshop` |
| sexfiles | The filesystem service | `servers/sexfiles` |
| sexnet | The network service (TCP/IP, DNS, Wi-Fi, Ethernet) | `servers/sexnet` |
| sexdrive | Storage drivers (NVMe, AHCI, VMD) | `apps/sexdrive`, `servers/sexdrive` |
| BDSM | Block Device Storage Manager: the block layer between sexdrive and sexfiles (partitions, the disk lens and write policy, RAID volumes, encryption at rest) | today spread over `crates/sex-disk`, `crates/sex-crypt`, `crates/sex-vmd`, sexdrive's disk lens and sexfiles' volumes; to be gathered under the name |
| Tuxedo | The temporary Linux driver bridge (see section 3) | `servers/tuxedo` |

The name table for apps without a canon name, and the state of each rename, is kept in
`docs/handoff/APP_NAMES_2026_11_14.md`.

Exempt: developer fixtures and tests (`hello`, `fortune`, `bench`, `heaptest`, `fputest`,
`fuzz`, `threads`, `stdhello`, `stdnet`, `chello`, `cpp`, `cxxhello`, `jit`, `wasm`, `hum` and its
`snoop`/`spin`/`doze`), and ports that keep their upstream names (`lua`, `python`, `rg`,
`fd`, `bat`, `ssh`, SDL2). Crate and directory names may lag a rename while other work is
in flight; what the person sees (window titles, launcher rows, commands) changes first.

## 7. Languages: the core is Rust; C++ is allowed in sandboxed programs outside it

Rule set by Andreas on 2026-12-04 (it widens the earlier browser-only allowance). The
kernel, the servers, the system libraries, the SDK (Leather) and our own apps stay Rust.
C++ (and C) is allowed in programs outside the core system, each running sandboxed as
its own program with only the grants of its row: games (Steam and Epic titles,
recompiled ports), DXVK, vkd3d-proton, Mesa/NVK, and ported engines such as V8. We do
not rewrite third-party games in Rust. Such a program reaches SexOS only through its C
library (`crates/sex-libc`) and our Rust interfaces, never through new kernel calls made
for it. Toolchain: the SexOS sysroot (`scripts/build_sysroot.sh`: clang configuration,
linker driver, sex-libc with its start code, libc++/libc++abi/libunwind with exceptions
and RTTI) and `sdk/cmake/sexos-toolchain.cmake`; `apps/cxxhello` is the pattern and its
test.
