# Image 66 UI, audio, and GA104 integration

The source integration branch `codex/image66-ui-gpu-integration` starts at
Claude's UI commit `596c28737`, merges the GA104 compute/NVK work, and adds
the HDMI/primary HDA ring-silence fixes. It is a merge target, not a signed
or accepted x17 release. The separate UI v321 and Bell v322 image builds own their
release numbers; the add-one hardware diagnostic must use v323 or later on
an exact accepted base.
The v321 signed image was produced from `596c28737` and accepted on the
x17 according to the OTA thread on PR #1024: slot B healthy, all 91 matching
`/bin` programs refreshed, and visible UI checks passed. Its HDMI and audio
behavior remains untested while the LG is off. Bell-only v322 is the next
release gate. The canonical repository is
`Xaebia/sexos`, with PR numbers retained after the transfer.

The UI base already contains Qupid's fullscreen/scaling source
(`5136e1f2e`) and Stream Tube's standalone playback, network launch grant,
and native redirect fixes. Its packaged `/bin` apps must be refreshed from
that same build, because installed copies override the program store.

## Source and host gates

* `cargo test --locked --offline -p sex-gpu-nv -p sex-satin` passed after the
  first UI/GPU merge. The later writable external-VRAM add-one fixture and
  typed GR-owned page path passed all 178 GPU library tests; the three
  compile-fail lifetime doctests passed in the source lane. They
  remains host-only until a server diagnostic and hardware receipt exist.
* `make -C ports/mesa-nvk check` passed, including the owner dispatcher,
  bound memory, slice, fixture, discovery, and presentation contract tests.
* `bash scripts/ga104_nak_sm86/verify.sh` passed the pinned Mesa fixture
  manifest.
* x86-64 release PIE checks passed for the GA104 add-one `sexgpu-nv` server,
  `sexbell`, and the standalone NVK resource and submit service features.
  `nvk-resource-v2-plan` also compiles inside the actual x86-64 GPU service;
  the v2 planner and authenticated inbox adapter are feature gated and do not
  advertise a live device. Host tests cover six bounded objects, same-epoch
  tickets, owed replies, and physical alias rejection against native spans.
  An R535 prepublication helper now stages and reads back one shared hierarchy
  for all six resources (62 present leaf PTEs in the measured admission case)
  and models exact-ticket channel retirement. A startup-batch planner now
  seals five/six private BOs into that one root before activating the adapter;
  a server-side producer now deterministically prepares the five/six BO
  startup layout and exposes handles only after root/grant verification.
  The authenticated bound-submit adapter snapshots one staging grant,
  validates the selected LOCAL binding, and advances completion only on
  verified ticket retirement. Its 25 host tests and separate plan/submit
  target builds pass. The add-one helper now accepts an exact aligned
  `GrVramReservation` page subrange and retains its validated resource for
  both mapping and PRAMIN readback; the existing copy-owned path remains.
  The server now stages the typed primary before root publication and
  carries its shader plan into the bound launch. A matching typed channel
  and retirement receipt are required before Poll can complete. Claude's
  PR #1024 pre-enable review drove bounded owner reply debt, best-effort
  foreign denials, unrelated inbox traffic passthrough, frozen Close and
  trusted owner-exit staging revocation, failure-to-Lost handling, and
  queue-before-grant activation. The wire reserves staging bytes [0,168)
  for Submit; the client transfers only after that prefix, and the server
  rejects overlap. The one-shot point and per-epoch context ID rule are
  documented. The server slice passed 28 host tests and plan target PIE;
  the client passed 15 host tests. A real staging grant, trusted owner-exit
  delivery, and same-VAS hardware execution remain unwired, so combined
  resource+submit stays compile-guarded.
  The resource+submit combined feature remains compile-guarded: one shared
  GPU epoch, execution VAS, inbox, and retirement contract must be proven
  before advertising capability or removing the guard.
* The v2 staging grant is still unavailable. The kernel rejects legacy
  CPU grant/map syscalls 50/51. Syscalls 54/55 query existing BOOT aliases.
  PD53 receives its private NVIDIA DMA pool and firmware, and the optional
  desktop shared pair names Display and PD53. There is no application staging
  alias in this graph. Live v2 needs authority to share one 4 KiB CPU page
  with the authenticated caller incarnation, a stable snapshot of its
  submit record, and an idempotent CPU revoke with stale-translation
  invalidation. The GPU DMA backing remains pinned separately. PD53 also
  needs trusted owner-exit delivery ordered before task ID reuse. A failed
  revoke now remains pending for a later timed inbox service tick, including
  after reply debt expires or the owner exits.
  [Syscall dispatch](../../kernel/src/syscalls/mod.rs)
  [BOOT grants](../../kernel/src/boot_memory.rs)
  [PD53 cleanup](../../servers/sexgpu-nv/src/nvk_resource_v2_inbox.rs)
* The pinned Mesa 25.0.3 native port pilot linked a SexOS x86-64 static PIE
  with upstream NAK `bitview`, then added a C/C++ link profile using the real
  SexOS startup, `sex-libc`, and compiler builtins. Meson configured all 195
  targets, generated NIR bindings, and compiled native Mesa objects. Scoped
  target shims now cover `asprintf` and Mesa's monotonic time/sleep/yield path;
  clean replay compiled `anon_file.c`, `os_time.c`, and `os_misc.c`. The port
  now uses SexOS `sysconf` for the 4096-byte page size and reports unknown
  total/available memory through Mesa's documented failure value. The next
  process-name handling, libc++ header order, and the no-loader fallback now
  compile. Production NAK binding generation now omits the test-only DRM
  hardware runner. Pinning Meson's native rustc to the target compiler
  revision produced a 55 MiB x86-64 `libnak_rs.a` with
  `nak_compiler_create` and `nak_compile_shader` exports. This archive is a
  generated build product, not a committed binary. A scoped FourCC header
  patch also compiled Mesa's headless WSI object with upstream XR24 and
  modifier values intact. The next observed full build stop is the Nouveau
  winsys (`nouveau_bo.c` and `nouveau_context.c`) reaching DRM's
  `sys/ioccom.h`; its GEM/VM_BIND and NVIF/channel calls need a native
  SexOS backend. The port now uses Mesa's custom physical-device enumeration
  hook and the real SexOS dispatcher instead of a fake DRM render node.
  A clean offline Ninja completed all 566 probe actions, including native
  NAK, and linked a direct NVK instance probe with a mapped 20-byte GNU
  build ID, RELATIVE-only relocations, and no imported Linux symbols. Host
  dispatcher tests return Vulkan success with zero devices for authenticated
  zero capabilities, and reject incomplete or lost positive-capability
  enumeration. A native `nvkmd_sexos` constructor now stages authenticated
  PD53 v1 identity/capacity data into Mesa's device boundary but returns
  no physical device or queue for incomplete/positive v1 data. A clean
  offline replay completed 567 build actions and host constructor tests.
  No x17 probe has run. Publishing a device still needs PCI segment/type,
  authoritative engine class and GPC/TPC/SM data, VRAM/BAR layout and
  limits, same-VAS execution, native timeline sync, and honest queue flags.
  A versioned 13-selector device-info v2 codec now validates a complete
  ordered, owner/epoch-matched snapshot and fails closed on unknown fields.
  PD53's matching read-only opcode serves only epoch, GA104 identity, and
  total VRAM when BOOT0 and R535 agree; all other selectors remain
  unavailable. Host codec and server tests pass; no complete device is
  reported.
  See
  [the port pilot](../../ports/mesa-nvk/mesa-port/README.md). No ICD was built.
* `ports/sexos-compute` adds a host-tested native compute client for bounded
  resources and a versioned resource-bound launch/poll wire. Its fake service
  proves the current contract (10 codec and 4 client tests), including exact
  duplicate acknowledgement without republishing. Real server submission,
  hardware completion, and CUDA binary compatibility remain open.
* PR #1081's driver fuzz workflow initially stopped before fuzzing because
  `fuzz/drivers/Cargo.lock` lacked the new GPU dependencies. The lockfile now
  records only those dependencies; offline locked metadata and x86-64 musl
  release checks pass locally. The new CI run remains the release gate.

## Kernel separation

The GPU/NVK changes in this branch add no lines under `kernel/src` relative
to the UI base. Hardware policy, RM ABI, command planning, and resource
lifetimes stay under `crates/sex-gpu-nv`, `crates/sex-pdx`, and
`servers/sexgpu-nv`. This follows PR #1079's half-kernel direction: the
kernel keeps generic lease, MMIO, DMA isolation, and reset mechanism, while
device-specific policy belongs in services. A dry-run merge with the current
PR #1079 head reports conflicts in `kernel/src/device_lease.rs` and
`kernel/src/devmgr.rs` as well as UI and Bell files; resolve these when the
release branches are reconciled, not during the v321 signing window.

A new **unsigned** one-module rehearsal based on the exact accepted v320 FAT
image SHA-256 `d198943d75a9caa7611e9b23aa130f73e6f1bc333f44ee3058b6992b6f1cbf05`
changed only `servers/sexgpu-nv`. Its GPU ELF SHA-256 is
`ecca7c29fae2342bab351357af55095e012e10282f9adc5b7d5`; the image
SHA-256 is `e7a2bfc8edf5e18c3dcfadff8680a61265ccd6f82a72e22af70b11bb683288d8`.
QEMU reached shell first paint, input acceptance, reference window layout,
and three Silkbar clock ticks. QEMU cannot execute the GA104 shader. This
rehearsal must be regenerated from the first accepted post-v322 image before
any signed x17 shader test.
The [post-v322 overlay runbook](X17_GA104_ADD_ONE_POST_V322.md) now has a
reproducible unsigned one-module tool requiring the exact accepted base SHA,
validating the replacement ELF and all FAT files, and emitting the two-boot
receipt fields. It was rehearsed on archived v320 only; it has not produced
an image from v322 or run on the x17.

## Hardware gates still open

1. On two fresh NVIDIA boots, prove the pinned SM86 add-one output, untouched
   zero Mesa fence, adjacent guard, `GP_GET=GP_PUT=1`, idle CHRAM for at least
   250 ms, and zero RM/VT-d fault deltas. See
   [the add-one runbook](X17_GA104_ADD_ONE_V320_OVERLAY_2026_12_04.md).
   A separate `diagnostic-compute-gr-vram-add-one` now has a source/target
   build receipt for the stronger owned slot-15 VRAM page test; it retains
   backing on any uncertain result. The latest static PIE GPU ELF SHA-256 is
   `26d1b38d1ba33b8624568ffe97262efa1f0aeba4d163d1b0106c5ff11df8d418`;
   `scripts/check_image66_rtx.py::verify_elf` accepted its ET_DYN load/entry
   layout. Neither shader variant has run on x17.
2. Qualify the Bell ring-silence fix on HDMI after v322: playback, mute,
   output switching, and no repeated stale tone.
3. Bind client resource mappings into the GR channel's **same** VAS, prove
   readback and retirement, then enable a combined NVK service. The current
   separate private resource VAS cannot supply Mesa's consuming channel.
   Mesa 25.0.3's measured device-startup envelope needs five retained
   allocations totaling 232 KiB and a temporary push that brings the
   six-object peak to 236–248 KiB. See
   [the admission budget](../../ports/mesa-nvk/DEVICE_ADMISSION.md); the
   present 32 KiB one-object service is rejected by its host gate.
4. Qualify `vkCreateDevice`, submission, sync, presentation, and the
   [first CUDA workload](GA104_CUDA_DRIVER_SUBSET_2026_12_04.md) on hardware.
