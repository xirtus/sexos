#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Capture one already-built NVK workload. This script never reboots or changes a GPU driver.
set -eu
umask 077

usage() {
    echo "usage: $0 NEW_OUTPUT_DIR WORKLOAD [ARG ...]" >&2
    exit 2
}

[ "$#" -ge 2 ] || usage
out=$1
shift
[ ! -e "$out" ] || { echo "output already exists: $out" >&2; exit 2; }
case "$out" in /*) ;; *) echo 'output path must be absolute' >&2; exit 2;; esac
case "${NVK_ORACLE_WORKLOAD:-generic}" in
    compute)
        [ -n "${NVK_ORACLE_SHADER_PATH:-}" ] || {
            echo 'compute capture requires NVK_ORACLE_SHADER_PATH' >&2; exit 2;
        }
        [ -n "${NVK_ORACLE_ICD_PATH:-}" ] &&
            [ -n "${NVK_ORACLE_MANIFEST_PATH:-}" ] &&
            [ -n "${NVK_ORACLE_MODULE_PATH:-}" ] &&
            [ -n "${NVK_ORACLE_GSP_PATH:-}" ] || {
                echo 'compute capture requires ICD, manifest, Nouveau module and GSP paths' >&2
                exit 2
            }
        case "$1" in
            */*) ;;
            *) echo 'compute capture requires an explicit executable file path' >&2; exit 2 ;;
        esac
        [ -f "$1" ] && [ -x "$1" ] || {
            echo 'compute capture requires an explicit executable file path' >&2; exit 2;
        }
        # Compare the driver the loader is asked to use with the files we hash.
        python3 - "$NVK_ORACLE_MANIFEST_PATH" "$NVK_ORACLE_ICD_PATH" <<'PYTHON'
import json
import os
from pathlib import Path
import sys

manifest = Path(sys.argv[1])
icd = Path(sys.argv[2])
try:
    if not manifest.is_absolute() or not icd.is_absolute():
        raise ValueError("manifest and ICD paths must be absolute")
    if os.environ.get("VK_DRIVER_FILES") != str(manifest):
        raise ValueError("VK_DRIVER_FILES must select the single pinned manifest")
    library = Path(json.loads(manifest.read_text())["ICD"]["library_path"])
    if not library.is_absolute() or library.resolve(strict=True) != icd.resolve(strict=True):
        raise ValueError("manifest must select the pinned ICD by absolute path")
    if not icd.is_file():
        raise ValueError("ICD must be a file")
except (KeyError, OSError, TypeError, ValueError) as err:
    sys.exit(f"invalid compute capture driver selection: {err}")
PYTHON
        ;;
    graphics)
        [ -n "${NVK_ORACLE_VERTEX_SHADER:-}" ] &&
            [ -n "${NVK_ORACLE_FRAGMENT_SHADER:-}" ] || {
                echo 'graphics capture requires both shader paths' >&2; exit 2;
            } ;;
    generic) ;;
    *) echo 'NVK_ORACLE_WORKLOAD must be compute, graphics or generic' >&2; exit 2;;
esac

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
debugfs=${NVK_ORACLE_DEBUGFS:-/sys/kernel/debug}
exec_arm=$debugfs/nouveau_r535_exec_arm_v1
ring_arm=$debugfs/nouveau_r535_gpfifo_arm_v7
exec_data=$debugfs/nouveau_r535_exec_v1
ring_data=$debugfs/nouveau_r535_gpfifo_v7
for file in "$exec_arm" "$ring_arm" "$exec_data" "$ring_data"; do
    [ -e "$file" ] || { echo "missing capture file: $file" >&2; exit 2; }
done

mkdir "$out"
armed=0
rpc_arm=$debugfs/nouveau_r535_copy_arm_v6
rpc_data=$debugfs/nouveau_r535_boot_v5
rpc_capture=${NVK_ORACLE_RPC:-0}
freeze() {
    if [ "$armed" -eq 1 ]; then
        status=0
        printf '0\n' > "$ring_arm" || status=1
        printf '0\n' > "$exec_arm" || status=1
        if [ "$rpc_capture" = 1 ]; then
            printf '0\n' > "$rpc_arm" || status=1
        fi
        [ "$status" -eq 0 ] || return "$status"
        armed=0
    fi
}
trap 'freeze' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

uname -a > "$out/uname.txt"
printf '%s\n' "$@" > "$out/command.argv"
if [ -f "$1" ]; then
    sha256sum "$1" > "$out/workload_binary.sha256"
fi
if [ -n "${NVK_ORACLE_ICD_PATH:-}" ]; then
    sha256sum "$NVK_ORACLE_ICD_PATH" > "$out/icd.sha256"
fi
if [ -n "${NVK_ORACLE_MODULE_PATH:-}" ]; then
    sha256sum "$NVK_ORACLE_MODULE_PATH" > "$out/module.sha256"
fi
if [ -n "${NVK_ORACLE_GSP_PATH:-}" ]; then
    sha256sum "$NVK_ORACLE_GSP_PATH" > "$out/gsp.sha256"
fi
if [ -n "${NVK_ORACLE_MANIFEST_PATH:-}" ]; then
    cp "$NVK_ORACLE_MANIFEST_PATH" "$out/icd_manifest.json"
    (cd "$out" && sha256sum icd_manifest.json > icd_manifest.sha256)
fi
if [ -n "${NVK_ORACLE_SHADER_PATH:-}" ]; then
    cp "$NVK_ORACLE_SHADER_PATH" "$out/shader.spv"
    (cd "$out" && sha256sum shader.spv > shader.sha256)
fi
if [ -n "${NVK_ORACLE_VERTEX_SHADER:-}${NVK_ORACLE_FRAGMENT_SHADER:-}" ]; then
    [ -n "${NVK_ORACLE_VERTEX_SHADER:-}" ] &&
        [ -n "${NVK_ORACLE_FRAGMENT_SHADER:-}" ] || {
            echo 'both graphics shader paths are required' >&2
            exit 2
        }
    cp "$NVK_ORACLE_VERTEX_SHADER" "$out/vertex.spv"
    cp "$NVK_ORACLE_FRAGMENT_SHADER" "$out/fragment.spv"
    (cd "$out" && sha256sum vertex.spv fragment.spv > shader.sha256)
fi

# Arm before process creation so channel setup and workload share one window.
armed=1
printf '1\n' > "$exec_arm"
printf '1\n' > "$ring_arm"
if [ "$rpc_capture" = 1 ]; then
    [ -w "$rpc_arm" ] && [ -r "$rpc_data" ]
    printf '1\n' > "$rpc_arm"
fi
set +e
NVK_ORACLE_CAPTURE="$out/producer.bin" X17_ORACLE_OUTPUT="$out" \
    "$@" > "$out/workload.stdout" 2> "$out/workload.stderr"
workload_status=$?
set -e
printf '%s\n' "$workload_status" > "$out/workload.exit"
freeze

# Read frozen snapshots. The workload must wait for its fence and full readback
# before exiting; a successful process exit alone is not GPU proof.
cat "$exec_data" > "$out/exec.bin"
cat "$ring_data" > "$out/ring.bin"
if [ "$rpc_capture" = 1 ]; then
    dd if="$rpc_data" of="$out/rpc.bin" bs=65537 count=1 iflag=fullblock status=none
fi
[ -s "$out/producer.bin" ] || {
    echo "producer capture missing; raw kernel snapshots retained in $out" >&2
    exit 1
}
(cd "$out" && sha256sum producer.bin exec.bin ring.bin > raw.sha256)
if [ "${NVK_ORACLE_WORKLOAD:-generic}" = graphics ] ||
    [ -e "$out/initial.bin" ] || [ -e "$out/readback.bin" ]; then
    [ -s "$out/initial.bin" ] && [ -s "$out/readback.bin" ] || {
        echo "incomplete workload readback in $out" >&2
        exit 1
    }
    if [ "${NVK_ORACLE_WORKLOAD:-generic}" = graphics ] || [ -e "$out/pixels.bin" ]; then
        [ -s "$out/pixels.bin" ] && [ "$(wc -c < "$out/pixels.bin")" -eq 64 ] || {
            echo "graphics pixel readback is not 64 bytes in $out" >&2
            exit 1
        }
        [ -s "$out/readback-witness.bin" ] &&
            [ "$(wc -c < "$out/readback-witness.bin")" -eq 4128 ] || {
            echo "graphics readback VA witness is missing or malformed in $out" >&2
            exit 1
        }
        (cd "$out" && sha256sum initial.bin readback.bin pixels.bin readback-witness.bin > workload.sha256)
    else
        (cd "$out" && sha256sum initial.bin readback.bin > workload.sha256)
    fi
fi
if [ -e "$out/shader.spv" ]; then
    [ -s "$out/shader_used.spv" ] && cmp -s "$out/shader.spv" "$out/shader_used.spv" || {
        echo "compute shader used differs from pinned input in $out" >&2
        exit 1
    }
    (cd "$out" && sha256sum shader_used.spv > used_shader.sha256)
fi
if [ -e "$out/vertex.spv" ] || [ -e "$out/fragment.spv" ]; then
    [ -s "$out/vertex_used.spv" ] && [ -s "$out/fragment_used.spv" ] &&
        cmp -s "$out/vertex.spv" "$out/vertex_used.spv" &&
        cmp -s "$out/fragment.spv" "$out/fragment_used.spv" || {
        echo "graphics shader used differs from pinned inputs in $out" >&2
        exit 1
    }
    (cd "$out" && sha256sum vertex_used.spv fragment_used.spv > used_shader.sha256)
fi
python3 "$script_dir/../extract_exec.py" "$out/exec.bin" \
    --ring "$out/ring.bin" > "$out/kernel-exec.json"
set --
if [ "${NVK_ORACLE_WORKLOAD:-generic}" = graphics ]; then
    set -- --require-target-raw
fi
if [ "${NVK_ORACLE_INDEX_ONLY:-0}" = 1 ]; then
    set -- "$@" --index-only
fi
python3 "$script_dir/decode.py" "$out/producer.bin" "$out/producer-export" \
    --kernel-exec-json "$out/kernel-exec.json" "$@"

if [ "$workload_status" -ne 0 ]; then
    echo "workload exited $workload_status; raw capture preserved in $out" >&2
    exit "$workload_status"
fi
echo "complete capture: $out"
