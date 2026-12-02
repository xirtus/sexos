# x17 Void NVIDIA 595 oracle: host-visible baseline and DEVICE_LOCAL round trip

Captured on 2026-12-02 from the Alienware x17's installed Void Linux, then reviewed by Daybreak. These are reproducible **NVIDIA proprietary-driver behavioral and ioctl baselines** for SexOS `sex-gpu-nv` work. They are not Nouveau results or GSP RPC payload captures.

## Hardware and driver receipt

| Item | Observed value |
| --- | --- |
| Boot medium | Capture script annotated internal Micron NVMe Void `/dev/nvme0n1p3`; the per-boot script did not independently measure its root mount |
| Kernel | `7.0.14_1` |
| GPU | RTX 3070 Laptop GA104M, PCI `0000:01:00.0`, ID `10de:24dd` |
| Bound driver | `nvidia`; Void package `nvidia-595.58.03_2`; userspace `595.58.03` |
| GSP | Active firmware version `595.58.03` from `nvidia-smi -q`; staged `/usr/lib/firmware/nvidia/595.58.03/gsp_ga10x.bin` SHA-256 `bedd3a55614bfa355ea8c7ff6c70adbd75381fe05fde347c00c26ef43f1a0675` |
| Kernel module | `nvidia.ko` SHA-256 `7fb025c55e02b13bf6ca82dd7d544bc564a8c0ecf19f69594fb691e1f6d1b4f5` |
| Vulkan | NVIDIA proprietary driver ID 4; probe SHA-256 `480fb7b5c8a7f8789c2bf6b6b9258ffef07b79ea206a3ad1b0847ccd9667626d`; ICD SHA-256 `8bf904abc1c5d6428a1f27cc5d4a3c9783d15231f17ce1ef8d25e9cab1f60d1c` |

The firmware hash is of the staged file. The capture identifies the active GSP **version**, but it cannot read back and hash the firmware bytes executing inside GSP. The original per-boot [hardware/driver receipts](data/x17_void_nvidia_595/boot-d2fad589-1e26-4ea2-8841-eb4978491a70/driver-receipt.txt), `nvidia-smi -q`, `/proc/driver/nvidia` snapshots and `result.txt` are now exported in **both** boot directories. Their unchanged [first SHA-256 manifest](data/x17_void_nvidia_595/boot-fa266ae5-88fe-4ccf-a447-60e48a9f7bb7/SHA256SUMS) and [second SHA-256 manifest](data/x17_void_nvidia_595/boot-d2fad589-1e26-4ea2-8841-eb4978491a70/SHA256SUMS) each verify all eight original files in their respective directories.

## Repeatable copy and ioctl sequence

The [exported probe source and binary](data/x17_void_nvidia_595/probe/PROVENANCE.md) show one application-level 4096-byte `vkCmdCopyBuffer` call, submit, fence wait, and destination `memcmp`. The [first run](data/x17_void_nvidia_595/boot-fa266ae5-88fe-4ccf-a447-60e48a9f7bb7/copy.txt) and [second run](data/x17_void_nvidia_595/boot-d2fad589-1e26-4ea2-8841-eb4978491a70/copy.txt) each reported expected and actual FNV64 `228d5a18db560325`, `match=yes`, and process exit 0. The two text outputs are byte-identical (SHA-256 `b5acbbbefaa9a83a1975c161ec4223d00bdf85a8cc8697a83f290043e9cc2564`). This is the probe's byte-comparison result, not an independently observed physical GPU copy. The exported source was compared byte-for-byte with the local source and rebuilt into an executable byte-identical to the captured binary; exact build and capture commands are in the provenance file.

The bounded [first ioctl trace](data/x17_void_nvidia_595/boot-fa266ae5-88fe-4ccf-a447-60e48a9f7bb7/ioctl.log) has 137,950 bytes (SHA-256 `6b60d260c5f1ab881aa207cb6a73aa6f5e57e4f6aa96318d5c07fa207cbeafec`). The [second trace](data/x17_void_nvidia_595/boot-d2fad589-1e26-4ea2-8841-eb4978491a70/ioctl.log) has 137,954 bytes (SHA-256 `bd883b0382581e3682b22ad3975310039d1a790d8123b7ef47ce0caded9e7b8f`). Each contains **1,062 top-level `ioctl()` syscalls**, and every recorded syscall return is `= 0`. `strace` does **not** reveal RM status inside the argument buffers. Device totals per run: 995 `/dev/nvidiactl`, 41 `/dev/nvidia0`, 18 renderD128, 6 renderD129, and 2 `/dev/nvidia-modeset`. The originally captured `ioctl-summary.txt` files match across boots, but their request-label parser truncates `_IOC` fields; use the raw traces or full normalized requests for exact identifiers.

The two raw traces differ in PIDs, timestamps, file descriptor numbers, and userspace addresses. After retaining device path, full top-level request, return value, and order while removing those runtime identifiers, all 1,062 lines match exactly. The shared [normalized sequence](data/x17_void_nvidia_595/normalized-ioctls.txt) has SHA-256 `6615e89808ecf68b24f2609d63b5e5d4000a39ccbf3de5ea24aea48c8628c11a`; the [normalizer source](data/x17_void_nvidia_595/probe/normalize_ioctls.py) reproduces it. This is a regression fingerprint for the same probe and stack across two reboots.

## No-copy control

A [same-boot paired control](data/x17_void_nvidia_595/control-boot-d2fad589/CONTROL.md) used one derivative executable in both modes. Both modes performed the same Vulkan setup, buffer allocation and initialization, empty or copy command-buffer submit, fence wait and readback. `--no-copy` omitted `vkCmdCopyBuffer` and left the destination at its initialized `0xa5` sentinel; copy mode reported the expected 4096-byte pattern. Both modes exited 0. Their top-level ioctl sequences were **identical** after normalization: 1,062 calls each, all syscall returns `= 0`, normalized SHA-256 `6615e89808ecf68b24f2609d63b5e5d4000a39ccbf3de5ea24aea48c8628c11a`. This limits what can be inferred from ioctl envelopes alone.

## Separate DEVICE_LOCAL round trip

The [bounded VRAM test and exact commands](data/x17_void_nvidia_595/device-local-boot-d2fad589/PROVENANCE.md) exported its [source](data/x17_void_nvidia_595/device-local-boot-d2fad589/vk_device_local_roundtrip_4k.c) (SHA-256 `aabb008043c63432e9a6f779e73853f9a464c8149da4ed8726441453a0b448e6`), [binary](data/x17_void_nvidia_595/device-local-boot-d2fad589/vk_device_local_roundtrip_4k) (SHA-256 `2a856e468c32f5cabf9faa5fe8e66e46df7243d6070e12320493674045e987ce`), [complete output](data/x17_void_nvidia_595/device-local-boot-d2fad589/roundtrip.txt) (SHA-256 `216de69ef38fa45f80e301ad2a9b9ce1ead43297eab8486dc71c9d0d9dfd7c10`), [bounded ioctl trace](data/x17_void_nvidia_595/device-local-boot-d2fad589/roundtrip.ioctl.log), and [SHA-256 manifest](data/x17_void_nvidia_595/device-local-boot-d2fad589/SHA256SUMS). It selected Vulkan queue family 0, flags `0xf` (graphics, compute, transfer, sparse binding), queue count 16. Staging: memory type 3, properties `0x6` (host visible/coherent), heap 1, heap flags `0x0`. Intermediate: memory type 1, properties `0x1` (device local, non-host-visible), heap 0, heap flags `0x1` (DEVICE_LOCAL). Readback: type 3, properties `0x6`, heap 1, heap flags `0x0`. Each allocation was 4096 bytes.

One command buffer performed a 4096-byte staging-to-intermediate copy, a transfer write-to-read buffer barrier, then a 4096-byte intermediate-to-readback copy. The single submit completed with fence result 0. The full 4096-byte `memcmp` matched, with expected and actual FNV64 `228d5a18db560325`; process exit was 0. This is a Vulkan behavioral result on memory selected from a DEVICE_LOCAL heap, **not** proof that the driver used CE2. The queue family selection alone cannot identify the hardware engine. A first trial without the required transfer barrier failed the byte comparison despite fence completion; that invalid synchronization was corrected before the exported successful run.

The [module provenance](data/x17_void_nvidia_595/device-local-boot-d2fad589/module-provenance.txt) records `modinfo -F license nvidia` = `NVIDIA`, Void package `nvidia-595.58.03_2`, and Kbuild linkage to prebuilt `nv-kernel.o_binary`: this exact loaded module is proprietary, not the open kernel module. Its named symbols expose no GSP send/receive function target, and tracefs is not mounted. A bounded function trace of GSP request/reply payloads is therefore unavailable on this exact boot without new instrumentation; no module rebuild or broad BAR trace was done. Any future 595 GSP payload must be compared against the R535 ABI before it can serve as an R535 wire reference.

## What these files do not reveal

`strace` prints the top-level NVIDIA ioctl request and argument pointer. It does not dump the pointed-to RM struct, nested pointers, object classes, GPU virtual addresses, pushbuffer contents, or GSP send/receive payloads. The paired no-copy control shows that these top-level request envelopes do **not** distinguish the copy from an empty submit here. The probe uses host-visible coherent buffers, so this result does not prove VRAM residency. Symbolic DRM ioctl names in `strace` can be number-decoder collisions and should not be read as evidence of another GPU driver.

Daybreak recommends phase-marked differential Vulkan probes, a bounded 595 UAPI-aware ioctl interposer for before/after struct bytes, then instrumentation of matching NVIDIA open kernel modules at GSP send/receive boundaries. Actual GSP RPC evidence is required before a protocol golden claim.

## Nouveau comparison status

The earlier Linux 6.13 Artix/Nouveau/535.113.01 boot loaded GSP firmware but failed `GSP_INIT_DONE` with `0x59`, so it never reached a copy. The first Garuda 6.19 custom boot produced no receipt. A corrected automatic Garuda v2 ISO has been staged on Ventoy but has **not** produced a runtime result. Keep all three cases distinct.

The [R535 Ventoy trace research](X17_R535_VENTOY_TRACE_RESEARCH_2026_12_02.md) now exports the original v4 boot receipt and a reproducibly extracted 6,224-byte `GSP_RUN_CPU_SEQUENCER` **GSP-to-CPU event payload**. It records the preceding sequencer poll timeout and the subsequent `0x59` result. This event is separate from the still-missing allocation, mapping, channel, and copy request/reply evidence.
