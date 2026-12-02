# R535 follow-on oracle harness design (draft, not an ISO)

This follows a **successful, complete v7 hardware receipt**. It is deliberately separate from the v7 command-capture image. No follow-on recorder has been linked, run in QEMU, or run on the x17.

## Build sequence

1. Freeze the accepted v7 ISO, kernel release, Nouveau module, firmware 535.113.01, Mesa NVK 25.0.3 package, copy probe, source commit, and raw receipt by SHA-256. Reproduce the v7 build in a disposable Btrfs reflink tree; never edit the v5/v6/v7 inputs in place.
2. Add one named producer hook per requested field. Before writing a worker phase, establish its actual pinned Linux 6.13.8 source site, binary record layout, arm/disarm operation, capacity, dropped/truncated counters, and decoder test vectors. A proposed field with no producer is `UNOBSERVED`, never inferred from a Vulkan queue or RM allocation.
3. Link and sign the full Nouveau module, verify vermagic/signature and both live-overlay and early-initramfs copies. Compile each user probe and verify live NVK interposition. Run parser fault fixtures and shell syntax checks.
4. Build a new, uniquely named ISO by replaying the accepted ISO's hybrid GRUB/EFI boot metadata. Rehearse startup, every enabled phase, failure receipt, manifest verification, and automatic reboot in UEFI QEMU with only a disposable Ventoy-shaped USB image. QEMU's missing GA104 must yield `SKIP_NO_GPU`, not a copy pass.
5. Only then identify the external Ventoy by PARTUUID `a1f12885-01`, filesystem UUID `4E21-0000`, exFAT label `Ventoy`, and USB parent. Stage the new ISO, hash after write and after a read-only remount. Keep all earlier ISOs. Never mount or write either internal SexOS partition.

## Boot profiles and phase order

Each phase gets its own arm epoch, bounded raw buffer, monotonic and wall-clock start/end stamps, exact command, exit code, counters, immutable raw files and SHA-256 manifest. Export and verify the phase before arming the next. On any failure, export an explicit failure receipt and reboot. No phase runs merely because an earlier phase timed out. Every `SKIP` records a reason and must not be counted as a hardware negative result.

| Profile | Phase | Control and measured case | Producer and required join |
| --- | --- | --- | --- |
| Shared trace | `idle` | No GPU workload for a bounded interval | PCI/VFN/Falcon/GSP IRQ hook, all seven R535 interrupt subtree-map pairs, owner and ack sequence, zero loss |
| Shared trace | `copy_control` | v7 no-copy sentinel | v7 RPC + EXEC + NVK + GPFIFO; IRQ and selected GMMU hooks; no copy-specific method pair |
| Shared trace | `copy_a`, `copy_b` | Two distinct 4 KiB payloads and fence tokens | Same producers plus channel/runlist/engine binding, selected PBDMA GET and handler source; full-byte compare and separate CPU notifications if claimed |
| Shared trace, separately armed | `memory` | Fresh sysmem and vidmem allocations, mapping and unmapping | Named Nouveau VMM/VRAM/PTE/TLB hooks with physical page custody and aperture/cache fields; no inference from absent RPCs |
| Queue diagnostic, separate image if needed | `queue_wrap` | Empty queue then bounded numbered submissions across one wrap | GPFIFO/USERD GET/PUT, doorbells, ordered distinct fences; reject duplicate/lost completion |
| Compute diagnostic, only if pinned NVK supports it | `compute_control`, `compute` | No-dispatch then deterministic dispatch writing known bytes | Shader/probe hash, command/queue/IRQ/GMMU hooks, full-byte output and fence; an unsupported path is `SKIP_UNSUPPORTED` |
| Offscreen render diagnostic, only if pinned NVK supports it | `render_control`, `render` | No-draw then small deterministic color target | Render-target bytes, fence, command and fault hooks; offscreen result does not prove display |
| Powered HDMI profile | `detached`, `connected`, `flip2` | HPD control, same sink and cable, two visible patterns | Raw EDID hash, DCB connector, SOR/head, mode, scanout surface, flip/vblank, photographed/observed visible pixels |
| Reset profile, last and separate | `pre_teardown`, `post_reload` | Completed copy before stop/free/unload and fresh copy after | PCI command/Transactions Pending/BAR/MSI, WPR2/GSP, owner and fault state; never certifies SexOS's reset or DMA release |

The first follow-on image should implement only `idle`, `copy_control`, `copy_a`, and `copy_b` with IRQ/VFN, selected memory and engine producer hooks. Queue wrap, invalid RM request, compute/render, HDMI and reset require their own enabled profile and source/probe readiness gates. Keep fault injection and reset out of the first shared-trace boot. Run v7 once first; repeat a decisive shared-trace case after a cold boot, then a warm boot only if timing or result differs. Increase repetitions only to estimate a measured intermittent failure rate.

## Acceptance and evidence limits

- **No silent loss:** any recorder overflow, truncation, gap, stale epoch, wrong boot ID, missing hook, missing raw file, wrong module/firmware/probe hash, manifest mismatch, failed fence, byte mismatch, unexpected IRQ source, or unknown phase status is a failed capture. Preserve it anyway.
- Join EXEC descriptors to CPU GPFIFO/USERD records, channel/runlist binding, PBDMA GET progression, IRQ owner and fence by timestamp/epoch and stable identifiers. Call CE2 physical execution proven only if the actual engine binding and source are read back; a `0xc7b5` object, subchannel or Vulkan queue family is insufficient.
- Host-visible R535 RPC bytes and host-side snapshots cannot disclose every proprietary GSP decision. Record exact wire input/output and competing hypotheses; mark internal branches `UNOBSERVED`. Do not treat NVIDIA 595/620 bytes as R535 wire references.
- Linux hardware success does not grant SexOS permission to retire DMA, unmask shared interrupts, display visible pixels, or reset the device. Those need independent SexOS receipts.

## Faster build workflow

Use a single versioned build driver that takes a read-only accepted ISO and a manifest of exact input hashes. It creates a fresh reflink source/ISO tree, checks patch order (`v5 -> v6 -> v7 -> follow-on`), builds only changed Nouveau objects plus a full module link, installs/signs/compresses, replaces both module locations, updates worker and GRUB, replays boot metadata, and emits a machine-readable receipt. Reject drift before staging. Keep module build, userspace probes, ISO packaging and QEMU export as distinct checkpoints so a failed producer does not require redoing earlier verified work. Archive failed logs and hashes alongside successful receipts.

`prepare_build.py MANIFEST.json NEW_TREE` implements the first checkpoint only.
Its input follows `build_manifest.schema.json`: a hashed baseline ISO, an
already patched source tree with hashed sentinel files, an ordered patch list,
and each patch's SHA-256. It verifies before copying, requires Btrfs reflinks,
runs `git apply --check` then `git apply` for each new patch, and writes
`NEW_TREE.build-stage.json`. Every later gate remains `PENDING`; this script
does not build modules, package an ISO, access Ventoy, or boot hardware.

Fixture check: `python3 -m unittest discover -s work/follow-on-harness -p 'test_*.py'`.
