#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
repo=$(CDPATH='' cd -- "$here/../.." && pwd)
input=$repo/docs/handoff/data/x17_r535_ventoy_gr/nvk_producer/workloads/compute_add_one.spv
hash=a97621c8ce2a2e49bf431b96d21c4a3b1ae2b699e5823cb36af43d5b3cea98a2
printf '%s  %s\n' "$hash" "$input" | shasum -a 256 -c

if [ "$#" -gt 1 ]; then
  echo "usage: $0 [REBUILT_OUTPUT_DIRECTORY]" >&2
  exit 2
fi
target=${1:-$here/fixture}
cd "$target"
shasum -a 256 -c "$here/fixture/SHA256SUMS"
