#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu

if [ "$#" -ne 1 ]; then
  echo "usage: $0 NEW_OUTPUT_DIRECTORY" >&2
  exit 2
fi
if [ -e "$1" ] || [ -L "$1" ]; then
  echo "output path already exists: $1" >&2
  exit 2
fi
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
repo=$(CDPATH='' cd -- "$here/../.." && pwd)
work=$(mktemp -d)
container=
cleanup() {
  if [ -n "$container" ]; then
    docker rm -f "$container" >/dev/null || :
  fi
  rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

mesa_hash=5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b
curl -fsSL https://archive.mesa3d.org/mesa-25.0.3.tar.xz -o "$work/mesa-25.0.3.tar.xz"
printf '%s  %s\n' "$mesa_hash" "$work/mesa-25.0.3.tar.xz" | shasum -a 256 -c
mkdir "$work/packagecache"
for name in syn quote proc-macro2 unicode-ident paste; do
  tar -xOf "$work/mesa-25.0.3.tar.xz" "mesa-25.0.3/subprojects/$name.wrap" > "$work/$name.wrap"
  url=$(sed -n 's/^source_url = //p' "$work/$name.wrap")
  file=$(sed -n 's/^source_filename = //p' "$work/$name.wrap")
  curl -fsSL "$url" -o "$work/packagecache/$file"
done
# Meson verifies each cache archive against source_hash in the pinned wraps.
cp "$here/build-linux.sh" "$here/export.c" "$here/mesa_export.inc" "$work/"
cp "$repo/docs/handoff/data/x17_r535_ventoy_gr/nvk_producer/workloads/compute_add_one.spv" "$work/"

image=debian@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
container=$(docker run -d --platform linux/arm64 "$image" sleep infinity)
docker exec "$container" mkdir /tmp/nak-fixture
docker cp "$work/." "$container:/tmp/nak-fixture/"
docker exec "$container" sh -ec '
  apt-get update
  apt-get install -y --no-install-recommends gcc g++ libc6-dev pkg-config \
    meson ninja-build bindgen rustc python3-mako python3-yaml libdrm-dev \
    libelf-dev libzstd-dev zlib1g-dev glslc spirv-tools xz-utils \
    libexpat1-dev bison flex cbindgen
  apt-get clean
'
docker exec --env "JOBS=${JOBS:-2}" "$container" sh /tmp/nak-fixture/build-linux.sh
docker cp "$container:/tmp/nak-fixture/output" "$1"
