# GA104 recorder x86-64 build receipt

Audited SexOS source `4f0cebf6ad3975deaaae355c0dfb86ca12fb3ec7` on
2026-12-03. The GPU-less QEMU boot verified module loading and both
debugfs recorders. The GA104 execution and pinned Artix release-ABI
checks still require separate runs.

## Nouveau module

| Input | SHA-256 |
| --- | --- |
| Upstream Linux 6.13.8 archive | `259afa59d73d676bec2ae89beacd949e08d54d3f70a7f8b0a742315095751abb` |
| [v5 startup patch](../x17_r535_ventoy_v5/nouveau-r535-boot-capture-v5.patch) | `194b03b323bbf1391501522548c3538095443f4bd1c07cbb80e61a859b71b1f8` |
| [v6 bounded RPC patch](../x17_r535_ventoy_v6/source/r535-copy-arm-v6.diff) | `e3ee0423b9ca334280acfca0eabeedc02f47b6b0075ec4dc471c39e653123c7a` |
| [v7 GPFIFO patch](../x17_r535_ventoy_v7/nouveau-gpfifo-v7.patch) | `7f9431a7bee669a033d4fbb83e2deb30a8dbd7aca92928d401ffb5eaba751297` |
| [EXEC v1 patch](nouveau-exec-v1.patch) | `1f5d44b2a65e85fb6829263d288e5b86939ad330144ac102635d88459e93d4ac` |

The disposable Debian 13.5 ARM64 guest cross-compiled the upstream source
with GCC 14.2.0 (Debian 14.2.0-19) and GNU binutils 2.44. The audit used
a small x86-64 kernel config with PCI, DRM, debugfs and modules.

```sh
# Run inside the unpacked Linux source. Set HANDOFF to docs/handoff/data.
git apply "$HANDOFF/x17_r535_ventoy_v5/nouveau-r535-boot-capture-v5.patch"
patch -p3 -i "$HANDOFF/x17_r535_ventoy_v6/source/r535-copy-arm-v6.diff"
git apply "$HANDOFF/x17_r535_ventoy_v7/nouveau-gpfifo-v7.patch"
python3 "$HANDOFF/x17_r535_ventoy_gr/apply_exec_capture.py" . --apply
export ARCH=x86_64 CROSS_COMPILE=x86_64-linux-gnu-
export KBUILD_BUILD_TIMESTAMP='2026-12-03 00:00:00 UTC'
export KBUILD_BUILD_USER=ga104-audit KBUILD_BUILD_HOST=ga104-audit
make tinyconfig
scripts/config -e 64BIT -e EXPERT -e MODULES -e MODULE_UNLOAD \
  -e PCI -e DEBUG_FS -e DRM -m DRM_NOUVEAU -e DRM_NOUVEAU_GSP_DEFAULT \
  -e BLK_DEV_INITRD -e RD_GZIP -e TTY -e SERIAL_8250 -e SERIAL_8250_CONSOLE \
  -e DEVTMPFS -e DEVTMPFS_MOUNT -e TMPFS -e PROC_FS -e SYSFS -e BINFMT_ELF
make olddefconfig
make -j6 bzImage modules
```

| Output | SHA-256 |
| --- | --- |
| `.config` | `aac8ee93bd083fa938edb64fd9f844aa114153a34d433652820b015efcde2776` |
| `bzImage` | `eb311d3ee0092dbe287b1d6f7d6b277827875b227a314cdca5820d3f908a939c` |
| `nouveau.ko` | `9b9e7dc44d911e6e09ecfa4b30770d576cc10b95581b6265c6e6789a379a2297` |
| Kernel build log | `f91a2f786f3b1254bff5dca916df54b50cd3cf60c626c85fb9d2f238965171d9` |
| QEMU serial log, original CRLF | `2f57d30dbf3b1a13fec19b9d15d9b1510b55d178367a5e2f0693ae64b28dfd3b` |
| [QEMU serial transcript, LF](x86_64_qemu_recorder_serial.txt) | `fcbf90cadb119b3e08a26238676658ec93c9cc51a390967c74a3f02e021a364a` |

`modinfo` reported vermagic `6.13.8 mod_unload` and all three recorder
parameters. QEMU 11.0.2 used q35, TCG, 768 MiB, two vCPUs and direct
kernel boot with a tiny gzip initramfs. Its init loaded the module
dependencies reported by `modinfo` before calling `finit_module` for
`nouveau.ko` with `r535_boot_capture=1 r535_gpfifo_capture=1
r535_exec_capture=1`. It wrote `1` then `0` to each EXEC and GPFIFO
arm endpoint and read both snapshots.

```sh
qemu-system-x86_64 -M q35,accel=tcg -m 768 -smp 2 -nodefaults \
  -no-reboot -display none -monitor none -serial file:recorder-serial.log \
  -kernel arch/x86/boot/bzImage -initrd recorder-initramfs.cpio.gz \
  -append 'console=ttyS0 panic=1'
```

```text
loaded /nouveau.ko
/sys/kernel/debug/nouveau_r535_exec_v1 has 48 bytes; magic R535EXEC
epoch 1
/sys/kernel/debug/nouveau_r535_gpfifo_v7 has 28 bytes; magic R535GPF7
epoch 1
GA104 recorder smoke PASS
```

## Void x86-64 userspace

The official Void x86-64 glibc root filesystem dated 2025-02-02 was
verified against its published SHA-256
`3f48e6673ac5907a897d913c97eb96edbfb230162731b4016562c51b3b8f1876`.
The audit updated its build packages from the Void repository, then ran
x86-64 binaries in a Debian 13.5 ARM64 guest through QEMU linux-user 10.0.13 and
`binfmt_misc`. This exercised Void's x86-64 glibc 2.41, Vulkan loader
1.4.363 and libdrm 2.4.134. The build tools were GCC 14.2.1 (20250405),
Rust 1.99.0, Meson 1.12.0, Ninja 1.13.2, bindgen 0.73.2, cbindgen 0.29.4, and Python 3.14.10.

The producer patcher's `--check` and apply verified all 12 paths against
Mesa 25.0.3 archive SHA-256
`5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b`.
The [patcher](nvk_producer/prepare_mesa.py) SHA-256 was
`37b9e9d8ab6f43a8e5d3db7643d2e8f0d45812c691d5c39c2b1f89e3521b9086`.

```sh
# Run inside the unpacked, patched Mesa archive.
meson setup build --buildtype=debug \
  -Dvulkan-drivers=nouveau -Dgallium-drivers=[] -Dplatforms=[] \
  -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dllvm=disabled \
  -Dlibunwind=disabled -Dvalgrind=disabled
ninja -j8 -C build src/nouveau/vulkan/libvulkan_nouveau.so
```

Both Vulkan workload executables built in Void with
`cc -std=c11 -O2 -Wall -Wextra -Werror <source> -lvulkan -o <output>`.
All three bundled shaders passed `spirv-val --target-env vulkan1.1`.
The 22 command/EXEC/compute/graphics tests, nine NVK producer tests,
and four GPFIFO tests also passed in the Void x86-64 root.

| Output | SHA-256 |
| --- | --- |
| `compute_add_one` | `688c6f4b63a92e54b8a693b8b32cfce9a83d278417f87cf1a139b6748324b26e` |
| `offscreen_triangle` | `af1a2a72bd8ffcd600b602740ec4edf119ce28e3d6e457f13156c4f667bd3036` |
| Void test log | `3b1ae4546e9f1ef68f2bf6d85fbab5eff5c3f1830e07dd81bf57805bf636d4bb` |
| Void workload build/validation log | `b5dc65eb5413269dc0151d054ed87e618abf2d875b24c0f8ddebb75a548ab8ab` |

The full patched headless ICD built and linked in 859 Ninja steps.
`file` identified an x86-64 shared object, and `ldd` resolved all
dependencies. A C smoke test loaded it with `RTLD_NOW`, negotiated ICD
interface 7, and called instance creation and device enumeration through
both the ICD entry points and Void's `libvulkan`. The loader selected
the freshly built library through an absolute-path manifest set via
`VK_DRIVER_FILES`. The root had no `/dev/dri` and no preload interposer.

```text
RTLD_NOW, ICD interface 7, ICD vkCreateInstance resolved
ICD vkCreateInstance = 0
ICD vkEnumeratePhysicalDevices = 0, count 0
libvulkan vkCreateInstance = 0
libvulkan vkEnumeratePhysicalDevices = -3, count 0
```

The loader reported that it found no valid GPUs. This explains its
`VK_ERROR_INITIALIZATION_FAILED` enumeration result alongside successful
direct ICD enumeration of zero devices. GA104 execution remains untested.

| Output | SHA-256 |
| --- | --- |
| `libvulkan_nouveau.so` | `857590d89c4f906cd13b70b84989c6ff10616ada0d2fac9dcfd00128d99a1473` |
| Mesa build log | `c722df9fac7b4cf71c024f4d8cfc7e9d22c3199f2a903c3add7fe513b79446be` |
| Void ICD/loader smoke log | `2036f0f4b4ca22a8c12d7cb2bd2ca78bc8bd5c7c38c078e7b284d94f1b813014` |
