#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
set -eu
[ "$#" = 1 ] || { echo "usage: $0 NEW_OUTPUT_DIR" >&2; exit 2; }
out=$1
mkdir "$out"
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
repo=$(CDPATH= cd -- "$here/../.." && pwd -P)
producer=$repo/docs/handoff/data/x17_r535_ventoy_gr/nvk_producer
compiler=${CC:-cc}
"$compiler" --version > "$out/compiler-version.txt"
pkg-config --modversion vulkan sdl2 > "$out/dependency-versions.txt"
git -C "$repo" rev-parse HEAD > "$out/build-commit.txt"
git -C "$repo" status --porcelain -- scripts/ga104_nvk_device_probe.c scripts/ga104_vulkan_oracle \
    docs/handoff/data/x17_r535_ventoy_gr > "$out/build-dirty.txt"
for entry in "enumerate:$repo/scripts/ga104_nvk_device_probe.c" "transfer:$here/transfer.c" \
    "compute:$producer/workloads/compute_add_one.c" "graphics:$producer/workloads/offscreen_triangle.c"
do
    # pkg-config emits compiler arguments.
    "$compiler" -std=c11 -Wall -Wextra -Werror $(pkg-config --cflags vulkan) "${entry#*:}" \
        $(pkg-config --libs vulkan) -o "$out/${entry%%:*}"
done
"$compiler" -D_POSIX_C_SOURCE=200809L -std=c11 -Wall -Wextra -Werror \
    $(pkg-config --cflags sdl2 vulkan) "$here/present.c" \
    $(pkg-config --libs sdl2 vulkan) -o "$out/present"
