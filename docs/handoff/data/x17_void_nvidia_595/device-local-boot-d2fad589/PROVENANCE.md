# Bounded DEVICE_LOCAL Vulkan round trip, current Void boot

Boot ID: `d2fad589-1e26-4ea2-8841-eb4978491a70`. This is a separate experiment from the two prior host-visible baseline captures. The source in this directory is the exact source compiled and run. `result.txt` records exit 0. `roundtrip.txt` is the complete application output; `roundtrip.ioctl.log` is the bounded top-level ioctl trace. `SHA256SUMS` hashes all exported artifacts. The ELF build ID is `dac42a63aaa6b823c1ca21efe978ab6a01b3c1e3`.

Commands were run from `/home/xirtus_void/Documents/Codex/2026-12-01/investigate-an-external-usb-ssd-boot`:

```sh
cc -O2 -Wall -Wextra outputs/vk_device_local_roundtrip_4k.c -lvulkan -o outputs/vk_device_local_roundtrip_4k
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/nvidia_icd.json strace -f -ttt -yy -s 256 -e trace=ioctl -o outputs/void-nvidia-device-local-roundtrip/boot-d2fad589-1e26-4ea2-8841-eb4978491a70/valid-synchronization/roundtrip.ioctl.log timeout 15s ./outputs/vk_device_local_roundtrip_4k >outputs/void-nvidia-device-local-roundtrip/boot-d2fad589-1e26-4ea2-8841-eb4978491a70/valid-synchronization/roundtrip.txt 2>&1
```

The source selects NVIDIA `10de:24dd`, reports queue family 0 with flags `0xf` (graphics, compute, transfer, sparse binding), and reports type/heap properties for all three buffers. Staging and readback use host-visible coherent memory type 3, heap 1 (`heap_flags=0x0`). The 4096-byte intermediate uses non-host-visible memory type 1, heap 0 (`heap_flags=0x1`, DEVICE_LOCAL). The command buffer contains staging-to-intermediate copy, a transfer-write-to-transfer-read buffer barrier, and intermediate-to-readback copy. One queue submit and a 5-second fence wait returned `VK_SUCCESS` (0); all 4096 bytes passed `memcmp`, expected and actual FNV64 both `228d5a18db560325`.

The initial trial without the barrier completed its fence but failed `memcmp`; its exit was 1. The Vulkan dependency was missing, so that trial is not evidence of a driver copy failure. The synchronized source and successful capture are the exported test. Vulkan queue family flags do not identify an NVIDIA CE engine; neither this trace nor the application result establishes CE2 use or GSP wire bytes.

`module-provenance.txt` contains direct module/package commands. `modinfo -F license nvidia` returned `NVIDIA`; Void installed `nvidia-595.58.03_2`, and this module links `nv-kernel.o_binary`. The loaded 595 module is proprietary, not the open kernel module. No named GSP send/receive functions are exposed in the module symbol search, and tracefs is unmounted. Consequently there is no concrete bounded GSP send/receive function trace to attach to this exact module in this boot. No rebuild or BAR trace was attempted.
