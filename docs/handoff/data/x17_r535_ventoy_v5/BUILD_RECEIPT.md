# Nouveau v5 amd64 object compile

Both modified Nouveau translation units compiled as x86-64 relocatable ELF objects against the patched Artix `6.13.8-artix1-1` tree. The generated kernel release was `6.13.8-artix1-1-x17-r535-v5`. Linking Nouveau, the full kernel and ISO remain pending, as do the Ventoy export rehearsal and x17 boot.

## Source and tools

The existing local Colima `sexos-ci` VM ran its cached `sexos-ci-runner:latest` image under QEMU user-mode amd64 emulation. The cached image ID was `sha256:0318777eb8fed8f261966b6c9941bb215ae1fa3957ddf56bde5f3192f7df0956`. The guest used GCC 13.3.0, GNU make 4.3, binutils 2.42, bindgen 0.66.1, pahole 1.25 and Rust 1.99.0 nightly. The official Artix recipe and config come from [Artix source commit 1c0e30887e478839bc87a3aff48dd9f6f5d646d9](https://gitea.artixlinux.org/packages/linux/commit/1c0e30887e478839bc87a3aff48dd9f6f5d646d9).

| Input or output | SHA-256 |
| --- | --- |
| Linux v6.13.8 tarball | `259afa59d73d676bec2ae89beacd949e08d54d3f70a7f8b0a742315095751abb` |
| Arch v6.13.8-arch1 compressed patch | `8807a915606709dd8ab98fa836fadefda39ed500c48377355be09fe9a2caaf81` |
| Artix PKGBUILD | `6c8e11795ef62c8dee51b256b1d5b6c4beffe7ed1903782068c5caf813ce8471` |
| Artix config | `5bdd05243afef68bff7eeb2e7ca247d502c7b5d16849bd938fe9e571cb092901` |
| Nouveau v5 patch | `194b03b323bbf1391501522548c3538095443f4bd1c07cbb80e61a859b71b1f8` |
| Toolchain-adjusted config after `make olddefconfig` | `5a2848dfa23033559d18721cb3883f0e3fb45bca897427b489ca4f1a9dcf98b0` |
| `r535.o` | `986056e27ed67beae987d2aa62d48f91ae0c3a6d6ab9b527217beb45d7df5fcb` |
| `nouveau_drm.o` | `a1ea97f3428edd579cf554d02a23ff4e1b11241634ae4dc2560f24ca99399a87` |

The prepared tree used the recipe's Arch patch, release-name substitution, package localversion, config and `olddefconfig`, plus `-x17-r535-v5` in `localversion.90-local`. The generated config retained `CONFIG_PCI=y`, `CONFIG_DRM_NOUVEAU=m`, `CONFIG_RUST=y`, `CONFIG_DEBUG_INFO_BTF=y` and `CONFIG_DEBUG_FS=y`. Config changes reflected toolchain versions and GCC feature detection.

## Scope of the compile

The standard Kbuild attempt generated headers and built objtool and the BTF ID resolver on retry. The Rust stage stopped because the cached Rust 1.99 nightly rejects the kernel's `-Z no-jump-tables` option. Ubuntu's bindgen 0.66.1 also panicked in Rust binding generation. The focused C check reused the generated headers and build tools:

```sh
make --no-print-directory -o prepare -j2 \
    drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.o \
    drivers/gpu/drm/nouveau/nouveau_drm.o
```

For a full Artix build, use GCC 14.2.1, binutils 2.44, rustc and rust-src 1.85.1, bindgen 0.71.1 and pahole 1.29 as recorded by the published config. Run normal Kbuild including `prepare`, `modpost`, module signing and packaging. The focused command above is a diagnostic for the already prepared C tree.

The patch adds no inline console or serial output. The selected RPC dump calls are bypassed while capture is enabled, and the captured MAILBOX0 poll suppresses its timeout warning after preserving the PTIMER result. Use the documented boot options to remove v4's trace logging.

## Local footprint

Mac available space was 172 GiB before the run, 171 GiB after guest extraction and compilation, and 172 GiB after cleanup. The downloaded tarball was 148,581,924 bytes. The guest's extracted source and build tree was 1.7 GiB, and the disposable container's writable layer was 1,999,659,008 bytes. The container and host tarball were removed, the original Docker context was restored, and the pre-existing Colima VM was stopped. About 1.6 MiB of temporary source excerpts and text logs remained. No object binaries or ISO were retained.
