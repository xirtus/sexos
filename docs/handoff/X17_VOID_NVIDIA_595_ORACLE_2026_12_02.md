# x17 Void NVIDIA 595 oracle: two verified 4 KiB copies

Captured on 2026-12-02 from the Alienware x17's installed Void Linux, then reviewed by Daybreak. These are reproducible **NVIDIA proprietary-driver behavioral and ioctl baselines** for SexOS `sex-gpu-nv` work. They are not Nouveau results or GSP RPC payload captures.

## Hardware and driver receipt

| Item | Observed value |
| --- | --- |
| Boot medium | Internal Micron NVMe Void `/dev/nvme0n1p3`; no USB required |
| Kernel | `7.0.14_1` |
| GPU | RTX 3070 Laptop GA104M, PCI `0000:01:00.0`, ID `10de:24dd` |
| Bound driver | `nvidia`; Void package `nvidia-595.58.03_2`; userspace `595.58.03` |
| GSP | Active firmware version `595.58.03` from `nvidia-smi -q`; staged `/usr/lib/firmware/nvidia/595.58.03/gsp_ga10x.bin` SHA-256 `bedd3a55614bfa355ea8c7ff6c70adbd75381fe05fde347c00c26ef43f1a0675` |
| Kernel module | `nvidia.ko` SHA-256 `7fb025c55e02b13bf6ca82dd7d544bc564a8c0ecf19f69594fb691e1f6d1b4f5` |
| Vulkan | NVIDIA proprietary driver ID 4; probe SHA-256 `480fb7b5c8a7f8789c2bf6b6b9258ffef07b79ea206a3ad1b0847ccd9667626d`; ICD SHA-256 `8bf904abc1c5d6428a1f27cc5d4a3c9783d15231f17ce1ef8d25e9cab1f60d1c` |

The firmware hash is of the staged file. The capture identifies the active GSP **version**, but it cannot read back and hash the firmware bytes executing inside GSP.

## Repeatable copy and ioctl sequence

The [first copy](data/x17_void_nvidia_595/boot-fa266ae5-88fe-4ccf-a447-60e48a9f7bb7/copy.txt) and [second copy](data/x17_void_nvidia_595/boot-d2fad589-1e26-4ea2-8841-eb4978491a70/copy.txt) each ran exactly one 4096-byte `vkCmdCopyBuffer` and reported expected and actual FNV64 `228d5a18db560325`, `match=yes`, and exit 0. The two copy outputs are byte-identical (SHA-256 `b5acbbbefaa9a83a1975c161ec4223d00bdf85a8cc8697a83f290043e9cc2564`). Both complete local bundles passed their SHA-256 manifests before selected files were copied here.

The bounded [first ioctl trace](data/x17_void_nvidia_595/boot-fa266ae5-88fe-4ccf-a447-60e48a9f7bb7/ioctl.log) has 137,950 bytes (SHA-256 `6b60d260c5f1ab881aa207cb6a73aa6f5e57e4f6aa96318d5c07fa207cbeafec`). The [second trace](data/x17_void_nvidia_595/boot-d2fad589-1e26-4ea2-8841-eb4978491a70/ioctl.log) has 137,954 bytes (SHA-256 `bd883b0382581e3682b22ad3975310039d1a790d8123b7ef47ce0caded9e7b8f`). Each contains **1,062 ioctl calls**, all returning success. Device totals per run: 995 `/dev/nvidiactl`, 41 `/dev/nvidia0`, 18 renderD128, 6 renderD129, and 2 `/dev/nvidia-modeset`. The [request summaries](data/x17_void_nvidia_595/boot-d2fad589-1e26-4ea2-8841-eb4978491a70/ioctl-summary.txt) match across boots.

The two raw traces differ in PIDs, timestamps, file descriptor numbers, and userspace addresses. After retaining device path, request, return value, and order while removing those runtime identifiers, all 1,062 lines match exactly. The shared [normalized sequence](data/x17_void_nvidia_595/normalized-ioctls.txt) has SHA-256 `6615e89808ecf68b24f2609d63b5e5d4000a39ccbf3de5ea24aea48c8628c11a`. This is a useful regression fingerprint for the same probe and stack across reboots.

## What these files do not reveal

`strace` prints the top-level NVIDIA ioctl request and argument pointer. It does not dump the pointed-to RM struct, nested pointers, object classes, GPU virtual addresses, pushbuffer contents, or GSP send/receive payloads. The sequence also includes Vulkan initialization and teardown; it does not isolate the calls implementing the copy. The probe uses host-visible coherent buffers, so this result does not prove VRAM residency. Symbolic DRM ioctl names in `strace` can be number-decoder collisions and should not be read as evidence of another GPU driver.

Daybreak recommends phase-marked differential Vulkan probes (init, allocation, empty submit, one copy), a bounded 595 UAPI-aware ioctl interposer for before/after struct bytes, then instrumentation of matching NVIDIA open kernel modules at GSP send/receive boundaries. Actual GSP RPC evidence is required before a protocol golden claim.

## Nouveau comparison status

The earlier Linux 6.13 Artix/Nouveau/535.113.01 boot loaded GSP firmware but failed `GSP_INIT_DONE` with `0x59`, so it never reached a copy. The first Garuda 6.19 custom boot produced no receipt. A corrected automatic Garuda v2 ISO has been staged on Ventoy but has **not** produced a runtime result. Keep all three cases distinct.
