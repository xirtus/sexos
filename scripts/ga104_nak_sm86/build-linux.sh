#!/bin/sh
# SPDX-License-Identifier: MIT
# Run in the Linux container created by build.sh.
set -eu

cd /tmp/nak-fixture
echo '5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b  mesa-25.0.3.tar.xz' | sha256sum -c
echo 'a97621c8ce2a2e49bf431b96d21c4a3b1ae2b699e5823cb36af43d5b3cea98a2  compute_add_one.spv' | sha256sum -c
spirv-val --target-env vulkan1.1 compute_add_one.spv
tar -xf mesa-25.0.3.tar.xz
rm mesa-25.0.3.tar.xz
cd mesa-25.0.3
cp -R ../packagecache subprojects/
cp ../mesa_export.inc src/nouveau/vulkan/
printf '\n%s\n' '#include "mesa_export.inc"' >> src/nouveau/vulkan/nvk_shader.c
meson setup build --wrap-mode=nodownload --buildtype=release -Doptimization=1 \
  -Dvulkan-drivers=nouveau -Dgallium-drivers=[] -Dplatforms=[] \
  -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dllvm=disabled \
  -Dlibunwind=disabled -Dvalgrind=disabled
ninja -j "${JOBS:-2}" -C build src/nouveau/vulkan/libvulkan_nouveau.so
libdir=$PWD/build/src/nouveau/vulkan
cc -std=c11 -O2 -Wall -Wextra -Werror ../export.c \
  -L"$libdir" -Wl,-rpath,"$libdir" -lvulkan_nouveau -o ../export
cd ..
mkdir output
env -i PATH=/usr/bin:/bin LC_ALL=C ./export compute_add_one.spv \
  output/compute_add_one.sm86.bin output/compute_add_one.nak-header.bin \
  output/compute_add_one.nak-assembly.txt > output/metadata.json
{
  printf 'architecture: %s\n' "$(uname -m)"
  for package in gcc g++ rustc bindgen cbindgen meson ninja-build libdrm-dev \
    spirv-tools glslc; do
    dpkg-query -W "$package"
  done
  du -sh mesa-25.0.3
  (cd "$libdir" && sha256sum libvulkan_nouveau.so)
  sha256sum export
} > output/compiler.txt
(cd output && sha256sum compute_add_one.sm86.bin compute_add_one.nak-header.bin \
  compute_add_one.nak-assembly.txt metadata.json compute_add_one.nak-qmd.bin \
  compute_add_one.nvk-root.bin compute_add_one.nvk-set0.bin > SHA256SUMS)
