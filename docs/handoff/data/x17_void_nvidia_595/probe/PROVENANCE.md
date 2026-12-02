# Probe and capture provenance

The original capture source is [`vk_copy_4k.c`](vk_copy_4k.c), SHA-256 `d95c2279241c55ab8b6db56bdceae2fefa9972a777528f5041f3b4e87e3f827b`. The exact exported source bytes were compared with the Void workspace source using `cmp -s`. The original capture executable is [`vk_copy_4k`](vk_copy_4k), SHA-256 `480fb7b5c8a7f8789c2bf6b6b9258ffef07b79ea206a3ad1b0847ccd9667626d`, ELF x86-64 PIE, Build ID `6b4307e8cd0931bb04282fe4dabcdd15b1ed64d6`. It dynamically links the Vulkan loader and glibc. The capture script is [`x17-void-nvidia-boot-capture.sh`](x17-void-nvidia-boot-capture.sh), SHA-256 `a5a41a5c305ff04ddf0b670e988b7b1ec978b9c5cd9c19f16db996eda5998b1c`.

On this Void system, `cc --version` reports GCC `14.2.1 20250405`. The source's build recipe is:

```sh
cc -O2 -Wall -Wextra vk_copy_4k.c -lvulkan -o vk_copy_4k
```

Rebuilding the exported source with that command produced SHA-256 `480fb7b5c8a7f8789c2bf6b6b9258ffef07b79ea206a3ad1b0847ccd9667626d`; `cmp -s` found the rebuilt and captured executables byte-identical. This is a source-to-binary byte comparison in the current toolchain. At capture time, the per-boot receipt hashed the binary, not the source or script; the source and script were exported and compared afterward.

The per-boot capture script ran this command, with `out` set to the specific boot directory, `probe` set to the absolute path of the captured binary, and `icd=/usr/share/vulkan/icd.d/nvidia_icd.json`:

```sh
VK_DRIVER_FILES="$icd" strace -f -ttt -yy -s 256 -e trace=ioctl \
    -o "$out/ioctl.log" timeout 15s "$probe" >"$out/copy.txt" 2>&1
```

The probe is the one in the exported source: it records one `vkCmdCopyBuffer(cmd, src, dst, 1, &region)` with `region.size=4096`, submits the command buffer, waits for a fence, maps the destination, calculates FNV64, and uses `memcmp` for the full-byte comparison. These are application-level observations, not proof of VRAM residency or a single physical DMA operation.

The control program [`vk_copy_4k_mode.c`](vk_copy_4k_mode.c) is a derivative of the original source. It changes the `main` signature to accept `--no-copy`, initializes a sentinel array, omits `vkCmdCopyBuffer` in that mode, and checks that the destination stayed at the sentinel after the same submit/wait/readback path. The paired control executable [`vk_copy_4k_mode`](vk_copy_4k_mode) was built with the same flags, `-lvulkan`, and GCC 14.2.1. See the [control receipt](../control-boot-d2fad589/CONTROL.md) for its exact commands and hashes.

The [normalizer](normalize_ioctls.py) retains each line's device path, full top-level ioctl request and syscall return in order, while dropping PID, timestamp, descriptor number and pointer address. It does not decode NVIDIA RM argument contents.
