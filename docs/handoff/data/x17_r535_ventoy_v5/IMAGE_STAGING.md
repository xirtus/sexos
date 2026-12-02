# Stage an Artix v5 image

The v5 patch passed the [amd64 C object check](BUILD_RECEIPT.md). The Mac has 172 GiB free and has no cached release-matched Linux builder or copy of the custom v4 ISO. The cached CI container uses Ubuntu GCC 13.3 and cannot complete Linux 6.13 Rust preparation with its newer Rust nightly and older bindgen. The exact historical packages are available from Artix. No package bodies or ISO were downloaded during this inventory.

## Matching builder

Use a disposable native amd64 Artix build VM with package signing and the date-pinned `system` and `world` repositories. Artix's 2025-03-24 snapshot has GCC `14.2.1+r753+g1cd744a6828f-1`, binutils `2.44-1`, Rust and rust-src `1:1.85.1-1`, rust-bindgen `0.71.1-1`, pahole `1:1.29-1`, Clang/LLVM `19.1.7-1`, and artools-iso `0.35.0-1`. Use the snapshot for dependencies as well so the dynamic toolchain libraries match. Retain signed package identities with `pacman -Q` and the kernel source and config hashes from the [build receipt](BUILD_RECEIPT.md). [Artix system archive](https://archive.artixlinux.org/repos/2025/03/24/system/os/x86_64/) · [Artix world archive](https://archive.artixlinux.org/repos/2025/03/24/world/os/x86_64/)

The indexed compressed packages for GCC, binutils, Rust, rust-src, bindgen, pahole, Clang and LLVM total about 192 MiB before dependencies. The kernel source adds 142 MiB. The source tree used 1.7 GiB during the two-object check. A complete kernel plus modules with the published debug-info config, live filesystem unpacking, and two ISO copies requires a separate multi-GiB scratch area. Keep those outputs on the build VM until the artifacts and hashes are verified.

## Build and link

1. Verify the release recipe's tarball, Arch delta and config, prepare the source as in the [build receipt](BUILD_RECEIPT.md), and apply `nouveau-r535-boot-capture-v5.patch`. Preserve the package's `6.13.8-artix1-1` release prefix and use a distinct `-x17-r535-v5` suffix. Record hashes of the pre- and post-`olddefconfig` files. The Artix package recipe also builds docs. The boot-image check can build `bzImage modules` directly using the same config and prepared sources.
2. Run normal Kbuild, including Rust preparation, module linking, BTF and modpost. Install the matched release modules into the staged live root. From a disposable Linux builder with the Artix dependencies available:

   ```sh
   make olddefconfig
   release=$(make -s kernelrelease)
   make -j"$(nproc)" bzImage modules
   make INSTALL_MOD_PATH="$live_root" modules_install
   depmod -b "$live_root" "$release"
   file arch/x86/boot/bzImage
   modinfo -b "$live_root" -k "$release" nouveau
   modprobe -d "$live_root" -S "$release" --show-depends nouveau
   ```

   Compare module vermagic with `$release`, verify `r535_boot_capture` in the module parameters, and record hashes of the kernel and actual installed module. For a smaller independent link check, the signed stock Artix headers package is 49 MiB. Confirm it includes the matching `Module.symvers` and prepared build headers. Build the whole patched Nouveau directory as an external module with `make -C "$headers" M="$patched_tree/drivers/gpu/drm/nouveau" modules` and record errors, vermagic, symbol versions and signer. This optional link check has yet to be run. Deploying such a module with the stock kernel would require matching symbol versions and an acceptable signing key under the live image's trust policy. [Artix stock kernel](https://archive.artixlinux.org/packages/l/linux/) · [Artix stock kernel headers](https://archive.artixlinux.org/packages/l/linux-headers/) · [Linux v6.13 external module build documentation](https://github.com/gregkh/linux/blob/v6.13.8/Documentation/kbuild/modules.rst)

## Preserve the known live image boot path

1. Obtain a local copy of the custom v4 ISO or its exact saved live-image profile and worker sources through an authorized path. The [v4 capture](https://github.com/xirtus/sexos/blob/d46074dcdc8b7fac4bf2274bb7667f9950edcf33/docs/handoff/X17_R535_VENTOY_TRACE_RESEARCH_2026_12_02.md) records ISO SHA-256 `7a6c4d156de2e537af870820a063082fda309981bf2c1362a9230e7597f27229`, but does not contain the ISO. A fresh image built with a stock Artix profile can rehearse export and packaging. Carry over v4's profile and worker to preserve the known startup baseline.
2. If starting from the ISO, inspect its file tree, `xorriso -indev "$v4_iso" -report_el_torito as_mkisofs`, bootloader entries, live root layout and original initramfs file list. Keep the volume ID, El Torito/EFI boot entries, live overlay hooks, and original AMD/Intel microcode layout. Replace the kernel and release-specific module tree together. Rebuild the initramfs with the same Artix live hooks and include the new module dependency data when Nouveau loads early. Add the staged firmware, GA104 aliases, `export.sh`, `decode.py` and full build provenance to the live root. Preserve the original root/overlay boot parameters and set the v5 Nouveau parameters from the [capture README](README.md). Use the original recipe's packer, or an ISO replay that retains the boot metadata identified by the inspection. Hash the resulting kernel, module, initramfs, squashfs image, firmware and ISO. [Artix buildiso documentation](https://wiki.artixlinux.org/Main/InstallationUsingBuildiso)
3. In an isolated x86-64 UEFI QEMU boot with no host block devices, verify live overlay, kernel release, Nouveau module resolution, debugfs file creation, and the export route on a throwaway exFAT image. A VM without GA104 can verify module loading and reading an empty recorder. Exercise the decoder's nonempty path separately with the archived v4 payload test. For the export rehearsal, attach only the throwaway disk as a USB device, assign it the expected filesystem and partition identifiers, and verify the saved file manifest from outside the guest. Retain that receipt separately from any hardware receipt.
4. Stage the ISO to actual boot media only after confirming the target device and current state. The first x17 test is a startup capture even if bind fails. The follow-on experiments need the hardware conditions in the [capture README](README.md).
