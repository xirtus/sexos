#!/usr/bin/env bash
# Self-build step 1 (docs/handoff/SELF_BUILD_PLAN_2026_11_30.md): the Linux guest that
# compiles a SexOS program on the x17, inside a Crossdress Linux (Drag) VM.
#
#   scripts/selfbuild/make_guest.sh PACKAGE OUT_DIR
#
# OUT_DIR/selfbuild-vmlinuz   Ubuntu's stock kernel (virtio-mmio and virtio-blk built in)
# OUT_DIR/selfbuild-initrd    initramfs: BusyBox, glibc, the linker, the tree's pinned Rust
#                             toolchain with rust-src, the source bundle of PACKAGE, /init
# On SexOS:  run drag @selfbuild-vmlinuz @selfbuild-initrd @OUT_FILE mem=2048
# Runs on an Ubuntu host (CI or a cloud container): packages come from apt, unpacked, not
# installed. Nothing here is built into the SexOS image.
set -euo pipefail
root_dir="$(cd "$(dirname "$0")/../.." && pwd)"
package="$1"; out="$(mkdir -p "$2" && cd "$2" && pwd)"
work="${SELFBUILD_WORK:-$(mktemp -d)}"; mkdir -p "$work"
[[ -n "${SELFBUILD_WORK:-}" ]] || trap 'rm -rf "$work"' EXIT
rootfs="$work/rootfs"; rm -rf "$rootfs"; mkdir -p "$rootfs" "$work/debs"

# 1. Userland from Ubuntu packages: a shell, the C library, and gcc as the linker for build
#    scripts and proc macros (cc1 is left out: nothing in step 1 compiles C).
kernel_pkg="$(apt-cache depends linux-image-virtual | awk '/Depends: linux-image-[0-9]/{print $2}')"
pkgs=(busybox-static libc6 libc6-dev libgcc-s1 gcc-13-x86-64-linux-gnu libgcc-13-dev binutils-x86-64-linux-gnu
      libbinutils libctf0 libctf-nobfd0 libsframe1 libjansson4 zlib1g libzstd1 libgprofng0 "$kernel_pkg")
(cd "$work/debs" && apt-get download "${pkgs[@]}" >/dev/null 2>&1)
for deb in "$work"/debs/*.deb; do
  case "$deb" in */linux-image-*) dpkg-deb -x "$deb" "$work/kernel" ;; *) dpkg-deb -x "$deb" "$rootfs" ;; esac
done
install -m 644 "$work"/kernel/boot/vmlinuz-* "$out/selfbuild-vmlinuz"
rm -rf "$rootfs"/usr/share/{doc,man,info,locale,lintian} "$rootfs"/usr/lib/gcc/x86_64-linux-gnu/13/{lto1,lto-wrapper,plugin} \
  "$rootfs"/usr/lib/x86_64-linux-gnu/{gconv,libgprofng*,gprofng} "$rootfs"/usr/bin/x86_64-linux-gnu-{gprofng*,dwp,gold,ld.gold}
# Ubuntu merges /bin and /lib into /usr; the packages carry only the /usr side.
for d in bin sbin lib lib64; do
  mkdir -p "$rootfs/usr/$d"
  if [[ -d "$rootfs/$d" && ! -L "$rootfs/$d" ]]; then cp -a "$rootfs/$d/." "$rootfs/usr/$d/"; rm -rf "$rootfs/$d"; fi
  [[ -e "$rootfs/$d" ]] || ln -s "usr/$d" "$rootfs/$d"
done
mkdir -p "$rootfs"/{proc,sys,dev,tmp,root,opt}
for applet in $("$rootfs/usr/bin/busybox" --list); do [[ -e "$rootfs/usr/bin/$applet" ]] || ln -s busybox "$rootfs/usr/bin/$applet"; done
ln -sf x86_64-linux-gnu-gcc-13 "$rootfs/usr/bin/cc"; ln -sf x86_64-linux-gnu-gcc-13 "$rootfs/usr/bin/gcc"
ln -sf x86_64-linux-gnu-ld.bfd "$rootfs/usr/bin/ld"

# 2. The tree's pinned toolchain (rust-toolchain.toml), with rust-src for -Z build-std.
sysroot="$(cd "$root_dir" && rustc --print sysroot)"
[[ -d "$sysroot/lib/rustlib/src/rust/library" ]] || { echo "toolchain has no rust-src"; exit 1; }
mkdir -p "$rootfs/opt/rust"
cp -a "$sysroot"/{bin,lib} "$rootfs/opt/rust/"
rm -rf "$rootfs"/opt/rust/bin/{rustdoc,rust-gdb,rust-gdbgui,rust-lldb} "$rootfs"/opt/rust/lib/rustlib/x86_64-unknown-none \
  "$rootfs"/opt/rust/lib/rustlib/x86_64-unknown-linux-gnu/bin/wasm-component-ld \
  "$rootfs"/opt/rust/lib/rustlib/src/rust/library/{stdarch/crates/stdarch-verify,portable-simd/crates/test_helpers} \
  "$rootfs"/opt/rust/lib/rustlib/{components,manifest-*,install.log,uninstall.sh,rust-installer-version,multirust-*}

# 3. The source bundle and /init.
python3 "$root_dir/scripts/selfbuild/bundle_source.py" "$package" "$rootfs/src"
install -m 755 "$root_dir/tools/selfbuild/init" "$rootfs/init"

# 4. newc cpio, zstd (Ubuntu's kernel has RD_ZSTD). Device nodes come from devtmpfs.
(cd "$rootfs" && find . -print0 | LC_ALL=C sort -z | cpio --null -o -H newc -R 0:0 --quiet | zstd "-${SELFBUILD_ZSTD:-19}" -T0 -q -o "$out/selfbuild-initrd" -f)
size() { stat -c %s "$1"; }
echo "selfbuild guest: package=$package kernel=$(basename "$work"/kernel/boot/vmlinuz-*) $(size "$out/selfbuild-vmlinuz") bytes, initrd $(size "$out/selfbuild-initrd") bytes ($(du -sm "$rootfs" | cut -f1) MiB unpacked)"
