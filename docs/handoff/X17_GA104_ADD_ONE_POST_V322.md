# Post-v322 headless GA104 add-one diagnostic

Use the first exact accepted image at or after the Bell v322 gate as
the base. Record its version, accepted slot, SHA-256, acceptance receipt
and the source commit used for the diagnostic. v321 is the accepted UI
baseline, and Bell-only v322 retains its separate queue. This procedure
produces an unsigned candidate for separately authorized headless GPU
proof after the Bell gate. It assigns no release version.

## Build and inspect the unsigned overlay

From a clean source checkout, verify the pinned Mesa SHA-256 manifest,
then build exactly one GPU diagnostic feature. The first proof uses
`diagnostic-compute-gr-mesa-add-one`. The later writable VRAM-page
proof uses `diagnostic-compute-gr-vram-add-one` with `--diagnostic vram`.
Neither diagnostic needs the NVK resource or submit service.

```sh
bash scripts/ga104_nak_sm86/verify.sh
RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' \
  cargo build --locked --offline --release -p sexgpu-nv \
  --target x86_64-unknown-none --features diagnostic-compute-gr-mesa-add-one
python3 scripts/image66_addone_overlay.py \
  "$ACCEPTED_FAT_IMAGE" target/x86_64-unknown-none/release/sexgpu-nv \
  "$UNSIGNED_FAT_IMAGE" --base-sha256 "$ACCEPTED_FAT_SHA256" \
  --diagnostic mesa > "$UNSIGNED_FAT_IMAGE.receipt.json"
```

The overlay snapshots and hashes the supplied base before changing it.
It validates the replacement as a static x86-64 ET_DYN with a
file-backed executable entry and checks the selected diagnostic marker
and the pinned SM86 program bytes. The receipt reports the input image,
old and new GPU ELF, and result SHA-256, ELF entry, and FAT inventory
difference. The candidate appears at the requested output path only
after validation. The only changed FAT file must be
`servers/sexgpu-nv`. The kernel, Limine configuration, installed apps
and Bell module are inherited from the accepted base. FAT allocation
metadata and the replacement directory entry can change.

Use the same mtools version for bit-for-bit reproduction. The script
uses a fixed UTC FAT timestamp for the replacement. Repeat with a new
output path and supply `--expect-image-sha256` from the first receipt
to check reproduction. Archive the receipt, source SHA, exact build
flags and the mtools version with the candidate. Confirm that the
qualified NVIDIA boot entry can reach the R535 pack on the installed
ESP, which the overlay does not modify.

A local FAT rehearsal can check contents and image hashes. Hardware
execution, signing, and reboot are separate gates. Use a separately
authorized one-time NVIDIA update and keep the accepted slot as
fallback. Preserve raw serial from power-on through terminal park.

## Required receipts on each of two fresh boots

The same unsigned input/device artifact provenance must be carried into
the separately approved signed image receipt. Each run must start with
a qualified first GPU and service epoch, zero baseline RM/VT-d faults,
verified R535 page tables, the correlated C56F/C7C0 child, and matching
RM/PF token with initial GET=PUT=0 and ready CHRAM. Record the complete
serial log, the boot identity, and the base, ELF and candidate hashes
for each run.

| Evidence | Mesa command-backed first proof | Later writable VRAM proof |
| --- | --- | --- |
| Staging | `[nvidia.compute.mesa_add_one] phase=staged`, program/root/set0/QMD sizes 192/2048/64/256 and `tpcs × 32768` scratch | `[nvidia.compute.vram_add_one] phase=initialized`, slot-15 VA `0x01e00000`, access RW, 4096 bytes, physical page and child `phase=vas_verified` |
| Publication | One `phase=published slot=0 put=1 dispatches=1` | One `phase=published put=1 dispatches=1` |
| Completion | `get=1 put=1 input=0xa5a55a59 output=0xa5a55a5a fence=0x00000000 guard=0x513ba710` | Same GET/PUT, input and output, with `page_verified=1 fence=0`. Full-page verification checks the unchanged seed, guard and tail. |
| Quiet window | Idle and fault-free CHRAM for at least 250 ms before the 1 s deadline, with `rm_fault_delta=0 vtd_delta=0` | Same, with repeated verification of the external page |

The v310 shader-free control released `0xc7c00001`. The Mesa shader's
QMD disables semaphore release, so its fence word stays zero. Any
timeout, mismatch, or uncertain publication requires retained backing
and terminal park. Preserve the first failure's raw receipts and avoid
submitting a second time in the same epoch. Use the
[v320 triage table](X17_GA104_ADD_ONE_V320_OVERLAY_2026_12_04.md#triage)
to classify the stop. The physical gate requires both fresh-boot
receipts and has no result from host builds or QEMU.
