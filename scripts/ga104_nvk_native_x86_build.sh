#!/usr/bin/env bash
# Compile the combined NVK capture patch in a native x86-64 Void rootfs.
# This is a build/link gate only; no GPU or x17 hardware is used.
set -Eeuo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
producer="$repo_root/docs/handoff/data/x17_r535_ventoy_gr/nvk_producer"
log_dir=${GA104_LOG_DIR:-"$repo_root/ga104-native-build-log"}
scratch_parent=${RUNNER_TEMP:-/tmp}
scratch=$(mktemp -d "$scratch_parent/ga104-nvk-x86.XXXXXXXX")
mkdir -p "$log_dir"
log="$scratch/build.log"
root="$scratch/void"
mounted_dev=0
mounted_proc=0

finish() {
    local rc=$?
    trap - EXIT
    {
        printf 'source_commit=%s\n' "$(git -C "$repo_root" rev-parse HEAD)"
        printf 'native_arch=%s\n' "$(uname -m)"
        printf 'exit_status=%s\n' "$rc"
        printf 'void_rootfs_sha256=%s\n' '3f48e6673ac5907a897d913c97eb96edbfb230162731b4016562c51b3b8f1876'
        printf 'mesa_archive_sha256=%s\n' '5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b'
        if [[ -f "$root/audit/mesa-25.0.3/build/src/nouveau/vulkan/libvulkan_nouveau.so" ]]; then
            printf 'linked_icd_sha256='
            sha256sum "$root/audit/mesa-25.0.3/build/src/nouveau/vulkan/libvulkan_nouveau.so" | cut -d' ' -f1
        else
            printf 'linked_icd_sha256=UNBUILT\n'
        fi
        if [[ -f "$log_dir/libvulkan_nouveau.stripped.so" ]]; then
            printf 'stripped_icd_sha256='
            sha256sum "$log_dir/libvulkan_nouveau.stripped.so" | cut -d' ' -f1
            printf 'stripped_icd_size_bytes=%s\n' \
                "$(stat -c %s "$log_dir/libvulkan_nouveau.stripped.so")"
        else
            printf 'stripped_icd_sha256=UNAVAILABLE\n'
        fi
        if [[ -f "$log_dir/icd-smoke.txt" ]]; then
            printf 'icd_smoke_log_sha256='
            sha256sum "$log_dir/icd-smoke.txt" | cut -d' ' -f1
        else
            printf 'icd_smoke_log_sha256=UNAVAILABLE\n'
        fi
        printf '\nLast 80 build log lines:\n'
        tail -n 80 "$log" 2>/dev/null || true
    } > "$log_dir/summary.txt"
    if [[ -f "$log" ]]; then tail -n 2000 "$log" | gzip -c > "$log_dir/build.log.gz"; fi
    if (( mounted_proc )); then sudo umount "$root/proc"; fi
    if (( mounted_dev )); then sudo umount "$root/dev"; fi
    # GitHub destroys RUNNER_TEMP with the ephemeral VM after the job.
    # Keep cleanup to unmounting; no recursive filesystem deletion here.
    exit "$rc"
}
trap finish EXIT

run() {
    printf '\n> ' >> "$log"
    printf '%q ' "$@" >> "$log"
    printf '\n' >> "$log"
    "$@" >> "$log" 2>&1
}

[[ $(uname -m) == x86_64 ]] || { printf 'Requires native x86_64\n' >&2; exit 2; }
command -v curl >/dev/null
command -v sha256sum >/dev/null
command -v xz >/dev/null
command -v strip >/dev/null
command -v timeout >/dev/null

run curl --fail --location --retry 3 --silent --show-error \
    https://repo-default.voidlinux.org/live/current/void-x86_64-ROOTFS-20250202.tar.xz \
    --output "$scratch/void-rootfs.tar.xz"
run curl --fail --location --retry 3 --silent --show-error \
    https://archive.mesa3d.org/mesa-25.0.3.tar.xz \
    --output "$scratch/mesa.tar.xz"
printf '%s  %s\n' \
    '3f48e6673ac5907a897d913c97eb96edbfb230162731b4016562c51b3b8f1876' "$scratch/void-rootfs.tar.xz" \
    '5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b' "$scratch/mesa.tar.xz" \
    | run sha256sum --check --status

mkdir -p "$root"
run sudo tar -xJf "$scratch/void-rootfs.tar.xz" -C "$root"
sudo cp /etc/resolv.conf "$root/etc/resolv.conf"
sudo mkdir -p "$root/audit/producer" "$root/audit/mesa-25.0.3"
sudo cp -a "$producer/." "$root/audit/producer/"
sudo cp "$repo_root/scripts/ga104_nvk_icd_smoke.c" "$root/audit/icd-smoke.c"
sudo cp "$repo_root/scripts/ga104_nvk_qmd_oracle.c" "$root/audit/qmd-oracle.c"
cargo run --locked --quiet --manifest-path "$repo_root/crates/sex-satin/Cargo.toml" \
    --example ga104_qmd_oracle > "$scratch/qmd-expected.bin"
test "$(stat -c %s "$scratch/qmd-expected.bin")" -eq 256
sudo cp "$scratch/qmd-expected.bin" "$root/audit/qmd-expected.bin"
cp "$scratch/qmd-expected.bin" "$log_dir/qmd-expected.bin"
run sudo tar -xJf "$scratch/mesa.tar.xz" -C "$root/audit" \
    --no-same-owner
run sudo mount --bind /dev "$root/dev"
mounted_dev=1
run sudo mount -t proc proc "$root/proc"
mounted_proc=1

# The pinned rootfs carries xbps. Packages are fetched from Void's official
# repository; log the resulting toolchain versions because they can advance.
run sudo chroot "$root" /bin/sh -ec '
    # The 2025 rootfs package manager predates the current repository.
    xbps-install -Sy -y -R https://repo-default.voidlinux.org/current xbps
    xbps-install -Sy -y -R https://repo-default.voidlinux.org/current \
        base-devel meson ninja pkg-config python3 python3-Mako python3-yaml \
        bison flex rust rust-bindgen cbindgen clang libdrm-devel \
        libpciaccess-devel eudev-libudev-devel zlib-devel libzstd-devel \
        expat-devel glslang-devel SPIRV-Tools-devel Vulkan-Headers \
        vulkan-loader-devel elfutils-devel file
    cc --version | head -n 1
    rustc --version
    meson --version
    ninja --version
    python3 --version
'

run sudo chroot "$root" /bin/sh -ec '
    python3 /audit/producer/prepare_mesa.py --check /audit/mesa-25.0.3
    python3 /audit/producer/prepare_mesa.py /audit/mesa-25.0.3
    cd /audit/mesa-25.0.3
    # GCC 15 treats a padding warning in this standalone NAK header as an
    # error. Suppress that diagnostic without changing any ABI field.
    sed -i "s/PRAGMA_DIAGNOSTIC_ERROR(-Wpadded)/PRAGMA_DIAGNOSTIC_IGNORED(-Wpadded)/" src/nouveau/compiler/nak.h
    meson setup build --buildtype=debug \
        -Dvulkan-drivers=nouveau -Dgallium-drivers=[] -Dplatforms=[] \
        -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dllvm=disabled \
        -Dlibunwind=disabled -Dvalgrind=disabled
    ninja -j2 -C build src/nouveau/vulkan/libvulkan_nouveau.so
    file build/src/nouveau/vulkan/libvulkan_nouveau.so
    ldd build/src/nouveau/vulkan/libvulkan_nouveau.so
    sha256sum build/src/nouveau/vulkan/libvulkan_nouveau.so
'

# Optional short-lived transfer artifact for Void. Keep the unstripped build
# hash above as the compile receipt; x17 ABI and loader checks remain separate.
lib="$root/audit/mesa-25.0.3/build/src/nouveau/vulkan/libvulkan_nouveau.so"
stripped="$log_dir/libvulkan_nouveau.stripped.so"
run sudo install -m 0644 "$lib" "$stripped"
run sudo strip --strip-unneeded "$stripped"
if (( $(stat -c %s "$stripped") > 64 * 1024 * 1024 )); then
    printf 'Stripped ICD exceeds 64 MiB artifact cap; omitting it.\n' >> "$log"
    sudo rm -- "$stripped"
fi

# Run inside the same Void rootfs as the link. Keep the direct ICD result and
# the loader's GPU-less result distinct; neither is x17 hardware validation.
if timeout --signal=TERM --kill-after=5s 30s sudo chroot "$root" /bin/sh -ec '
    if [ -d /dev/dri ]; then
        ls -l /dev/dri
    else
        printf "/dev/dri absent on runner\n"
    fi
    cd /audit/mesa-25.0.3
    cc -std=c11 -O2 -Wall -Wextra -Werror /audit/icd-smoke.c \
        -ldl -lvulkan -o /audit/icd-smoke
    cat > /audit/nouveau-icd.json <<EOF
{"file_format_version":"1.0.0","ICD":{"library_path":"/audit/mesa-25.0.3/build/src/nouveau/vulkan/libvulkan_nouveau.so","api_version":"1.3.0"}}
EOF
    export VK_DRIVER_FILES=/audit/nouveau-icd.json
    /audit/icd-smoke /audit/mesa-25.0.3/build/src/nouveau/vulkan/libvulkan_nouveau.so
' > "$scratch/icd-smoke.log" 2>&1; then
    smoke_status=0
else
    smoke_status=$?
fi
tail -n 100 "$scratch/icd-smoke.log" > "$log_dir/icd-smoke.txt"
cat "$log_dir/icd-smoke.txt" >> "$log"
printf 'icd_smoke_exit=%s\n' "$smoke_status" >> "$log"
(( smoke_status == 0 ))

# This compares the compiled NAK function, not a second copy of SexOS's
# bitfield encoder. It runs on the native x86 CI host without a GPU.
if timeout --signal=TERM --kill-after=5s 30s sudo chroot "$root" /bin/sh -ec '
    cd /audit/mesa-25.0.3
    cc -std=gnu11 -O2 -Wall -Wextra \
        -DUTIL_ARCH_LITTLE_ENDIAN=1 -DUTIL_ARCH_BIG_ENDIAN=0 \
        -DHAVE_PTHREAD=1 -DHAVE_STRUCT_TIMESPEC=1 \
        -Iinclude -Isrc -Isrc/compiler -Isrc/compiler/nir -Isrc/nouveau/compiler \
        -Isrc/nouveau/headers -Ibuild/src -Ibuild/src/compiler \
        -Ibuild/src/compiler/nir -Ibuild/src/nouveau/compiler \
        /audit/qmd-oracle.c -ldl -o /audit/qmd-oracle
    /audit/qmd-oracle \
        /audit/mesa-25.0.3/build/src/nouveau/vulkan/libvulkan_nouveau.so \
        /audit/qmd-nak.bin
    sha256sum /audit/qmd-expected.bin /audit/qmd-nak.bin
    cmp -l /audit/qmd-expected.bin /audit/qmd-nak.bin | head -n 32 || true
    cmp /audit/qmd-expected.bin /audit/qmd-nak.bin
' > "$scratch/qmd-oracle.log" 2>&1; then
    qmd_status=0
else
    qmd_status=$?
fi
{ head -n 30 "$scratch/qmd-oracle.log"; printf '\n[final 60 lines]\n'; tail -n 60 "$scratch/qmd-oracle.log"; } > "$log_dir/qmd-oracle.txt"
cat "$log_dir/qmd-oracle.txt" >> "$log"
printf 'qmd_oracle_exit=%s\n' "$qmd_status" >> "$log"
if [[ -f "$root/audit/qmd-nak.bin" ]]; then
    sudo cp "$root/audit/qmd-nak.bin" "$log_dir/qmd-nak.bin"
fi
(( qmd_status == 0 ))
